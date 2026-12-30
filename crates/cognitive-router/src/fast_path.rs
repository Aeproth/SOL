use chrono::Local;
use serde::{Deserialize, Serialize};
use sol_types::{Language, PersonalitySliders, ResponseMode};

/// Deterministic L0 Fast-Path Commands (<1 ms, 0 LLM tokens, #12, #163, #429, #566)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum InstantCommand {
    TimeNow,
    WizLights { target: String, on: bool, scene: Option<String>, dimming: Option<u8> },
    VlcToTv { move_window: bool, route_audio: bool },
    MediaControl { action: String },
    LaunchApp { app_name: String, exe: String },
    OpenUrlInChrome { label: String, url: String },
    MoveSolWindow { target: String },
    TuneVoice {
        num_steps: Option<u8>,
        speed: Option<f32>,
        pause_ms: Option<u16>,
        active_ref: Option<u8>,
        guidance_scale: Option<f32>,
        summary_sv: String,
    },
    LearnPronunciation { word: String, spoken: String },
    LearnWordFromMic { word: String },
    LearnPreference { rule: String },
    OpenAndType { app: String, text: String },
    AdjustPersonality { slider: String, delta: i8 },
    ToggleAirGap { enable: bool },
    ToggleIncognito { enable: bool },
    UndoLastAction,
    IntroduceGuest { name: String },
    EndGuestMode,
    RespectMode { enable: bool },
    SelfDiagnostics,
    SwitchLanguage(Language),
    SwitchResponseMode(ResponseMode),
    GlobalPanicStop,
    StopSpeaking,
    ShutdownSol,
    MeetingControl { start: bool },
    TogglePtt { enable: bool },
    ShortcutRecord { start: bool },
    SaveShortcut { name: String },
    LaunchSteamGame { game: String },
    OpenVisualPlanBoard,
    StartFocusTimer { task: String, minutes: u64 },
    StopFocusTimer,
}

/// UTF-8-safe case-insensitive span search returning exact char-boundary `(start, end)` byte offsets in `haystack`.
/// Never panics on leading whitespace or Unicode characters whose `.to_lowercase()` changes byte length (e.g. `İ`).
fn find_ci_span(haystack: &str, needle_lower: &str) -> Option<(usize, usize)> {
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    if needle_chars.is_empty() {
        return Some((0, 0));
    }
    let hay_chars: Vec<(usize, char)> = haystack.char_indices().collect();
    for start_idx in 0..hay_chars.len() {
        let mut matched_len = 0usize;
        let mut ok = true;
        for &(b_off, ch) in &hay_chars[start_idx..] {
            let mut broke = false;
            for lc in ch.to_lowercase() {
                if matched_len >= needle_chars.len() || lc != needle_chars[matched_len] {
                    ok = false;
                    broke = true;
                    break;
                }
                matched_len += 1;
            }
            if broke {
                break;
            }
            let end_byte = b_off + ch.len_utf8();
            if matched_len == needle_chars.len() {
                return Some((hay_chars[start_idx].0, end_byte));
            }
        }
        if !ok {
            continue;
        }
    }
    None
}

/// Strip a case-insensitive trailing suffix from `s` safely on UTF-8 char boundaries.
fn strip_ci_suffix<'a>(s: &'a str, suffix_lower: &str) -> &'a str {
    let suf_chars: Vec<char> = suffix_lower.chars().collect();
    let s_chars: Vec<(usize, char)> = s.char_indices().collect();
    if s_chars.len() < suf_chars.len() {
        return s;
    }
    let start_pos = s_chars.len() - suf_chars.len();
    let mut lowered = Vec::with_capacity(suf_chars.len() + 2);
    for &(_, ch) in &s_chars[start_pos..] {
        lowered.extend(ch.to_lowercase());
    }
    if lowered == suf_chars {
        &s[..s_chars[start_pos].0]
    } else {
        s
    }
}

/// Sub-1 ms deterministic intent matcher executed BEFORE calling Gemini or Ollama
pub fn match_instant_command(input: &str) -> Option<InstantCommand> {
    let trimmed = input.trim();
    let low = trimmed.to_lowercase();
    let word_count = trimmed.split_whitespace().count();
    let is_question = trimmed.ends_with('?')
        || [
            "why ", "how ", "what ", "what's ", "whats ", "do you ", "did you ", "are you ",
            "can you explain", "could you explain", "tell me ", "varför ", "hur ", "vad ", "berätta ",
        ]
        .iter()
        .any(|p| {
            low.starts_with(p)
                || low.starts_with(&format!("hey sol {p}"))
                || low.starts_with(&format!("hej sol {p}"))
                || low.starts_with(&format!("hey sol, {p}"))
                || low.starts_with(&format!("hej sol, {p}"))
        });

    // Global Panic Stop (<20 ms kills audio + active UI/Chrome automation!)
    if low.contains("stopp sol") || low.contains("sol stopp") || low == "nödstopp" || low == "emergency stop" {
        return Some(InstantCommand::GlobalPanicStop);
    }

    // Instant Mute (#150, #419)
    if matches!(low.as_str(), "tyst" | "stopp" | "räcker" | "ok tack" | "tack det räcker" | "strunt i det" | "quiet" | "stop") {
        return Some(InstantCommand::StopSpeaking);
    }

    // Standalone Explicit Language Switch ("speak Swedish", "switch to English", "Hej Sol, prata svenska")
    // Uses exact full-utterance match (`Language::detect_standalone_switch`) so bundled requests
    // ("Switch to Swedish, what's the weather.", "Byt till engelska, släck lampan") NEVER get intercepted early!
    if let Some(target_lang) = Language::detect_standalone_switch(trimmed) {
        return Some(InstantCommand::SwitchLanguage(target_lang));
    }

    // Explicit Skydive Response Mode Switch ("switch to voice", "svara med röst", "switch to text", "text mode")
    if let Some(target_mode) = ResponseMode::detect_explicit_switch(trimmed) {
        return Some(InstantCommand::SwitchResponseMode(target_mode));
    }

    // Live Self-Learning Pronunciation ("uttala Notepad som Noot-päd från och med nu")
    if let Some((_, after_uttala)) = find_ci_span(trimmed, "uttala ") {
        let rest = &trimmed[after_uttala..];
        if let Some((som_start, som_end)) = find_ci_span(rest, " som ") {
            let word = rest[..som_start].trim().trim_matches(['"', '\'', '.', ',']);
            let mut spoken = rest[som_end..].trim().trim_matches(['"', '\'', '.', ',', '!']);
            for suffix in [" från och med nu", " framöver", " hädanefter", " i fortsättningen"] {
                spoken = strip_ci_suffix(spoken, suffix).trim().trim_matches(['"', '\'', '.', ',', '!']);
            }
            if !word.is_empty() && !spoken.is_empty() {
                return Some(InstantCommand::LearnPronunciation {
                    word: word.to_string(),
                    spoken: spoken.to_string(),
                });
            }
        }
    }

    // Mic-based Pronunciation Learning ("Sol, lär dig säga [ord]")
    for cue in ["lär dig säga ", "lär dig uttala "] {
        if let Some((_, after_cue)) = find_ci_span(trimmed, cue) {
            let word = trimmed[after_cue..]
                .trim()
                .trim_matches(['"', '\'', '.', ',', '!', '?']);
            if !word.is_empty() && !word.to_lowercase().contains(" som ") {
                return Some(InstantCommand::LearnWordFromMic {
                    word: word.to_string(),
                });
            }
        }
    }

    // Persistent Owner Preference / Behavior Rule ("kom ihåg regeln: ...", "spara regel ...", "remember this rule: ...")
    // Deliberately avoids hijacking conversational sentences like "Kom ihåg att vi pratade om Pane igår, vad sa vi?"!
    if !is_question {
        for cue in [
            "kom ihåg som regel att ",
            "kom ihåg som regel ",
            "kom ihåg regeln: ",
            "kom ihåg regeln ",
            "spara regeln: ",
            "spara som regel att ",
            "spara regel att ",
            "ny regel: ",
            "remember this rule: ",
            "remember the rule: ",
            "remember this rule ",
            "save rule: ",
        ] {
            if let Some((_, after_cue)) = find_ci_span(trimmed, cue) {
                let rule = trimmed[after_cue..]
                    .trim()
                    .trim_matches(['"', '\'', '.', '!']);
                if rule.len() >= 4 {
                    return Some(InstantCommand::LearnPreference {
                        rule: rule.to_string(),
                    });
                }
            }
        }
        // Short standalone "kom ihåg att <fact>" without conversational follow-up clauses
        if word_count <= 10
            && !low.contains('?')
            && !low.contains(" vi pratade")
            && !low.contains(" vad ")
            && let Some((_, after_cue)) = find_ci_span(trimmed, "kom ihåg att ")
        {
            let rule = trimmed[after_cue..]
                .trim()
                .trim_matches(['"', '\'', '.', '!']);
            if rule.len() >= 4 {
                return Some(InstantCommand::LearnPreference {
                    rule: rule.to_string(),
                });
            }
        }
    }

    // Deterministic Multi-Step Observe-Act-Verify: "öppna [app] och skriv [text]" (Notepad, Kalkylatorn, etc.)
    if (low.contains("öppna ") || low.contains("starta "))
        && !low.contains("chrome")
        && !low.contains("discord")
        && !low.contains("http")
        && let Some((och_start, och_end)) = find_ci_span(trimmed, " och skriv ")
    {
        let open_end = find_ci_span(trimmed, "öppna ")
            .map(|(_, e)| e)
            .or_else(|| find_ci_span(trimmed, "starta ").map(|(_, e)| e));
        if let Some(s) = open_end
            && s < och_start
        {
            let app = trimmed[s..och_start].trim().trim_matches(['"', '\'', ',']);
            let text = trimmed[och_end..]
                .trim()
                .trim_matches(['"', '\'']);
            if !app.is_empty() && !text.is_empty() {
                return Some(InstantCommand::OpenAndType {
                    app: app.to_string(),
                    text: text.to_string(),
                });
            }
        }
    }

    // Time (#12)
    if low.contains("vad är klockan") || low.contains("hur mycket är klockan") || low == "what time is it" {
        return Some(InstantCommand::TimeNow);
    }

    // Undo (#339, #685)
    if low == "ångra" || low.contains("ångra det där") || low.contains("ta tillbaka det där") || low == "undo" {
        return Some(InstantCommand::UndoLastAction);
    }

    // Air-Gap / Offline (#344)
    if low == "kör lokalt" || low.contains("aktivera lokalt läge") || low.contains("offline-läge") || low.contains("air gap") {
        return Some(InstantCommand::ToggleAirGap { enable: true });
    }
    if low.contains("slå på moln") || low.contains("hybrid-läge") {
        return Some(InstantCommand::ToggleAirGap { enable: false });
    }

    // Incognito (#687) — requires explicit activation phrasing (never hijacks "Hur fungerar inkognito i Chrome?")
    if !is_question
        && (low.contains("glöm det här sen")
            || low.contains("aktivera inkognito")
            || low.contains("slå på inkognito")
            || low.contains("starta inkognito")
            || low == "inkognito"
            || low.contains("privat läge")
            || low.contains("enable incognito")
            || low.contains("incognito mode on"))
    {
        return Some(InstantCommand::ToggleIncognito { enable: true });
    }

    // Respect Mode / DND (#600)
    if !is_question && (low.contains("stör mig inte") || low.contains("respektläge")) {
        return Some(InstantCommand::RespectMode { enable: true });
    }

    // Self-diagnostics (#399) — NEVER hijacks warm small talk like "Hur mår du?"!
    if low.contains("kör självtest") || low == "sol doctor" || low == "run diagnostics" {
        return Some(InstantCommand::SelfDiagnostics);
    }

    // Introduce / End Guest Mode (#604)
    if !is_question && let Some(rest) = low.strip_prefix("det här är ") {
        let name = rest.split([',', '.', ' ']).next().unwrap_or("Gäst").trim();
        if !name.is_empty() && word_count <= 6 {
            return Some(InstantCommand::IntroduceGuest { name: name.to_string() });
        }
    }
    if !is_question && (low.contains("avsluta gästläge") || low.contains("gästen har gått") || low.contains("end guest mode")) {
        return Some(InstantCommand::EndGuestMode);
    }

    // Live Zero-Restart Voice Tuning over iceoryx2 — strictly guarded against conversational questions
    // (e.g. "Why is SOL slower?" or "How does bilingual ASR work?" MUST go to Gemini, NEVER TuneVoice!)
    if !is_question && word_count <= 14 {
        let mut num_steps: Option<u8> = None;
        let mut speed: Option<f32> = None;
        let mut pause_ms: Option<u16> = None;
        let mut active_ref: Option<u8> = None;
        let mut guidance_scale: Option<f32> = None;
        let mut parts: Vec<&str> = Vec::new();

        if low.contains("återställ röst") || low.contains("reset voice") {
            num_steps = Some(12);
            speed = Some(1.00);
            pause_ms = Some(200);
            active_ref = Some(4);
            guidance_scale = Some(2.0);
            parts.push("återställer rösten till standard");
        } else {
            if low.contains("mindre metallisk") || low.contains("bättre röst") || low.contains("mer naturlig röst") || low.contains("less metallic") {
                num_steps = Some(16);
                guidance_scale = Some(2.0);
                parts.push("höjer röstkvaliteten");
            } else if low.contains("tydligare röst") || low.contains("skarpare röst") || low.contains("clearer voice") {
                num_steps = Some(16);
                guidance_scale = Some(2.25);
                parts.push("gör rösten lite tydligare");
            } else if low.contains("max röstkvalitet") || low.contains("32 steg") {
                num_steps = Some(24);
                parts.push("sätter max röstkvalitet");
            } else if low.contains("snabbare röst") || low.contains("10 steg") || low.contains("12 steg") {
                num_steps = Some(10);
                speed = Some(1.04);
                parts.push("byter till snabbare röst");
            }

            if low.contains("prata lite lugnare") || low.contains("prata lugnare") || low.contains("prata långsammare") || low.contains("sakta ner rösten") || low.contains("speak calmer") || low.contains("speak slower") || low.contains("talk slower") {
                speed = Some(0.93);
                pause_ms = Some(240);
                parts.push("pratar lite lugnare");
            } else if low.contains("prata snabbare") || low.contains("speak faster") || low.contains("talk faster") {
                speed = Some(1.08);
                pause_ms = Some(120);
                parts.push("höjer tempot lite");
            }

            if low.contains("piggare röst") || low.contains("mer energi i rösten") || low.contains("livligare röst") || low.contains("energetic voice") {
                active_ref = Some(2);
                speed = Some(1.04);
                parts.push("byter till piggare och varmare röst");
            } else if low.contains("kvällsröst") || low.contains("mjukare röst") || low.contains("lugnare röst") || low.contains("lugn röst") || low.contains("calm voice") || low.contains("ref_calm") {
                active_ref = Some(1);
                if speed.is_none() {
                    speed = Some(0.94);
                }
                parts.push("byter till lugnare röst");
            } else if low.contains("varmare röst") || low.contains("varm röst") || low.contains("warmer voice") || low.contains("ref_warm") {
                active_ref = Some(2);
                parts.push("byter till varmare röst");
            } else if low.contains("fokuserad röst") || low.contains("focused voice") || low.contains("ref_focused") {
                active_ref = Some(3);
                parts.push("byter till fokuserad röst");
            } else if low.contains("tvåspråkig röst") || low.contains("bilingual voice") || low.contains("ref_bilingual") {
                active_ref = Some(4);
                parts.push("byter till tvåspråkig röstprofil");
            } else if low.contains("standardröst") || low.contains("normal röst") || low.contains("ref_main") {
                active_ref = Some(0);
                parts.push("återgår till standardrösten");
            }
        }

        if !parts.is_empty() {
            return Some(InstantCommand::TuneVoice {
                num_steps,
                speed,
                pause_ms,
                active_ref,
                guidance_scale,
                summary_sv: format!("Klart, jag {} direkt utan omstart.", parts.join(" och ")),
            });
        }
    }

    // Live Voice Adjustment of 5-Slider Personality Equalizer (#621) — explicit tone commands only!
    if !is_question && word_count <= 10 {
        if low.contains("mindre skämt") || low.contains("sluta skämta") {
            return Some(InstantCommand::AdjustPersonality { slider: "rolig".into(), delta: -25 });
        }
        if low.contains("mer humor") || low.contains("var roligare") {
            return Some(InstantCommand::AdjustPersonality { slider: "rolig".into(), delta: 20 });
        }
        if low.contains("mer bestämd") || low.contains("var mer bestämd") || low.contains("var rakare") {
            return Some(InstantCommand::AdjustPersonality { slider: "bestamd".into(), delta: 20 });
        }
        if low.contains("mjukare ton") || low.contains("mer behaglig") || low.contains("var lugnare") {
            return Some(InstantCommand::AdjustPersonality { slider: "behaglig".into(), delta: 15 });
        }
        if low.contains("mer flörtig") {
            return Some(InstantCommand::AdjustPersonality { slider: "flortig".into(), delta: 20 });
        }
        if low.contains("mindre flörtig") {
            return Some(InstantCommand::AdjustPersonality { slider: "flortig".into(), delta: -25 });
        }
    }

    // VLC -> TV & Per-App Audio Routing (#403-#406)
    if !is_question && low.contains("vlc") && (low.contains("tv") || low.contains("bio")) {
        let only_audio = low.contains("bara") && low.contains("ljud");
        return Some(InstantCommand::VlcToTv {
            move_window: !only_audio,
            route_audio: true,
        });
    }

    // WiZ Lights local UDP (<50 ms, 0 tokens, #323, #601) — crisp imperative commands in SV & EN!
    if !is_question && word_count <= 10 {
        if (low.contains("släck") && (low.contains("lamp") || low.contains("skrivbord") || low.contains("rum") || low.contains("ljus")))
            || ((low.contains("turn off") || low.contains("switch off")) && (low.contains("lamp") || low.contains("light")))
        {
            let target = if low.contains("skrivbord") || low.contains("desk") {
                "desk_lamp"
            } else if low.contains("rum") || low.contains("vardagsrum") || low.contains("room") {
                "room_lamp"
            } else {
                "all"
            };
            return Some(InstantCommand::WizLights { target: target.into(), on: false, scene: None, dimming: None });
        }
        if (low.contains("tänd") && (low.contains("lamp") || low.contains("skrivbord") || low.contains("rum") || low.contains("ljus")))
            || ((low.contains("turn on") || low.contains("switch on")) && (low.contains("lamp") || low.contains("light")))
        {
            let target = if low.contains("skrivbord") || low.contains("desk") {
                "desk_lamp"
            } else if low.contains("rum") || low.contains("vardagsrum") || low.contains("room") {
                "room_lamp"
            } else {
                "all"
            };
            return Some(InstantCommand::WizLights { target: target.into(), on: true, scene: None, dimming: Some(80) });
        }
        if low.contains("mysbelysning") || low.contains("dejt-läge") || low.contains("dejtläge") {
            return Some(InstantCommand::WizLights { target: "all".into(), on: true, scene: Some("date_mys".into()), dimming: Some(22) });
        }
        if low.contains("fokusljus") || low.contains("jobbläge") {
            return Some(InstantCommand::WizLights { target: "all".into(), on: true, scene: Some("focus".into()), dimming: Some(85) });
        }
        if low.contains("festläge") || low.contains("party-ljus") {
            return Some(InstantCommand::WizLights { target: "all".into(), on: true, scene: Some("party".into()), dimming: Some(75) });
        }
    }

    // Linger Meeting Recorder instant toggle (<1 ms)
    if !is_question && word_count <= 8 {
        if low.contains("starta mötesinspelning")
            || low.contains("spela in möte")
            || low.contains("start meeting recording")
            || low.contains("record meeting")
        {
            return Some(InstantCommand::MeetingControl { start: true });
        }
        if low.contains("stoppa mötesinspelning")
            || low.contains("avsluta mötesinspelning")
            || low.contains("stop meeting recording")
            || low.contains("end meeting recording")
        {
            return Some(InstantCommand::MeetingControl { start: false });
        }
    }

    // Push-to-Talk (`Ctrl+Space`) instant toggle (<1 ms, word-bounded so "don't use push to talk" never enables!)
    if !is_question && word_count <= 9 && (low.contains("push to talk") || low.contains("push-to-talk") || low.split(|c: char| !c.is_alphanumeric()).any(|w| w == "ptt")) {
        let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
        let has_word = |t: &str| words.contains(&t);
        if low.contains("stäng av")
            || low.contains("avaktivera")
            || low.contains("turn off")
            || has_word("disable")
            || has_word("off")
            || has_word("av")
            || has_word("don't")
            || has_word("inte")
        {
            return Some(InstantCommand::TogglePtt { enable: false });
        }
        if low.contains("slå på")
            || low.contains("sätt på")
            || low.contains("turn on")
            || has_word("aktivera")
            || has_word("enable")
            || has_word("on")
            || has_word("på")
        {
            return Some(InstantCommand::TogglePtt { enable: true });
        }
    }

    // Focus / Pomodoro Timer instant control (<1 ms; requires explicit start/stop verb so "Planera min dag med 3 fokuspass" is NEVER hijacked!)
    if !is_question && word_count <= 12 {
        if low.contains("stoppa fokus")
            || low.contains("avsluta fokus")
            || low.contains("avbryt fokus")
            || low.contains("stoppa timern")
            || low.contains("stop focus")
            || low.contains("cancel focus")
            || low.contains("stop timer")
        {
            return Some(InstantCommand::StopFocusTimer);
        }
        let has_focus_noun = low.contains("fokuspass")
            || low.contains("pomodoro")
            || low.contains("focus timer")
            || low.contains("focus session");
        let has_start_verb = ["starta", "kör ", "sätt ", "start ", "begin ", "set "]
            .iter()
            .any(|v| low.contains(v));
        let is_planning = low.contains("planera") || low.contains("plan ") || low.contains("dagsplan");
        if has_focus_noun && has_start_verb && !is_planning {
            let mins = low
                .split(|c: char| !c.is_ascii_digit())
                .filter_map(|s| s.parse::<u64>().ok())
                .find(|&n| (1..=180).contains(&n))
                .unwrap_or(25);
            return Some(InstantCommand::StartFocusTimer {
                task: "Djupfokus".into(),
                minutes: mins,
            });
        }
    }

    // Visual Plan Board instant open (<1 ms — ONLY for pure "open/show board", passes "planera min dag" to LLM!)
    if !is_question
        && word_count <= 7
        && (low == "visa min plan"
            || low == "öppna min plan"
            || low == "öppna dagsplanen"
            || low == "visa dagsplanen"
            || low == "öppna plantavlan"
            || low == "open plan board"
            || low == "show my plan")
    {
        return Some(InstantCommand::OpenVisualPlanBoard);
    }

    // Teachable Shortcuts / Demonstration Recorder ("Börja spela in snabbkommando" / "Spara detta som ett snabbkommando <namn>")
    if !is_question {
        if word_count <= 9
            && (low.contains("avbryt inspelning av snabbkommando")
                || low.contains("sluta spela in snabbkommando")
                || low.contains("cancel shortcut recording")
                || low.contains("stop recording shortcut"))
        {
            return Some(InstantCommand::ShortcutRecord { start: false });
        }
        if word_count <= 9
            && (low.contains("börja spela in snabbkommando")
                || low.contains("spela in snabbkommando")
                || low.contains("titta hur jag gör")
                || low.contains("lär dig hur jag öppnar")
                || low.contains("start recording shortcut")
                || low.contains("record shortcut"))
        {
            return Some(InstantCommand::ShortcutRecord { start: true });
        }
        for pat in [
            "spara detta som ett snabbkommando",
            "spara det som ett snabbkommando",
            "spara som snabbkommando",
            "save this as a shortcut",
            "save as shortcut",
        ] {
            if let Some((_, end)) = find_ci_span(trimmed, pat) {
                let name = trimmed[end..]
                    .trim()
                    .trim_start_matches([':', '-', ' '])
                    .trim_end_matches(['.', '!', '?'])
                    .trim()
                    .to_string();
                return Some(InstantCommand::SaveShortcut {
                    name: if name.is_empty() { "Mitt snabbkommando".into() } else { name },
                });
            }
        }
    }

    // Explicit Self-Shutdown (<1 ms, guarded against questions like "hur stänger man av Sol?")
    if !is_question
        && word_count <= 10
        && (low.contains("stäng av dig")
            || low.contains("stäng av sol")
            || low.contains("stäng ner dig")
            || low.contains("stäng ner sol")
            || low.contains("avsluta sol")
            || low.contains("avsluta dig")
            || low.contains("shut yourself down")
            || low.contains("shut down sol")
            || low.contains("shut off yourself")
            || low.contains("shut yourself off")
            || low.contains("turn yourself off")
            || low.contains("turn off yourself")
            || low.contains("turn off sol")
            || low.contains("power off sol")
            || low.contains("close sol")
            || low.contains("quit sol")
            || low.contains("exit sol")
            || low.contains("close yourself"))
    {
        return Some(InstantCommand::ShutdownSol);
    }

    // Instant Sol Overlay Move (<1 ms, 0 LLM tokens) when user asks Sol to get out of the way / move screens
    if !is_question
        && word_count <= 14
        && (low.contains("flytta ") || low.contains("move "))
        && (low.contains("fliken")
            || low.contains("bubblan")
            || low.contains("fönstret")
            || low.contains("sol")
            || low.contains("ivägen")
            || low.contains("i vägen")
            || low.contains("in the way")
            || low.contains("in my game")
            || low.contains("out of the way")
            || low.contains("första skärmen")
            || low.contains("first screen")
            || low.contains("primary screen")
            || low.contains("andra skärmen")
            || low.contains("second screen")
            || low.contains("other screen"))
    {
        let target = if low.contains("andra skärmen") || low.contains("second screen") || low.contains("other screen") {
            "second_screen"
        } else if low.contains("första skärmen") || low.contains("first screen") || low.contains("primary screen") {
            "first_screen"
        } else if low.contains("vänster") || low.contains("left") {
            "top_left"
        } else if low.contains("höger") || low.contains("right") {
            "top_right"
        } else if low.contains("nere") || low.contains("ner") || low.contains("bottom") {
            "bottom_right"
        } else {
            "away"
        };
        return Some(InstantCommand::MoveSolWindow {
            target: target.to_string(),
        });
    }

    // Instant App Launchers (<1 ms, 0 LLM tokens) — ONLY crisp short imperatives, NEVER hijacks questions/discussions!
    let is_multi_step = low.contains(" och ")
        || low.contains(" and ")
        || low.contains("skriv")
        || low.contains("sök")
        || low.contains("klicka")
        || low.contains("skicka")
        || low.contains("gå till")
        || low.contains("navigera")
        || low.contains("discord")
        || low.contains("hemsida")
        || low.contains("chatt")
        || low.contains("type")
        || low.contains("search");
    if !is_question && word_count <= 7 && (low.contains("öppna ") || low.contains("starta ") || low.contains("open ")) && !is_multi_step {
        let sites: &[(&[&str], &str, &str)] = &[
            (&["youtube"], "YouTube", "https://www.youtube.com"),
            (&["gmail", "mailen", "min mail"], "Gmail", "https://mail.google.com/mail/u/0/#inbox"),
            (&["kalender", "calendar"], "Google Calendar", "https://calendar.google.com/calendar/u/0/r/agenda"),
            (&["google"], "Google", "https://www.google.com"),
            (&["twitch"], "Twitch", "https://www.twitch.tv"),
            (&["github"], "GitHub", "https://github.com"),
        ];
        for &(keys, label, url) in sites {
            if keys.iter().any(|k| low.contains(k)) {
                return Some(InstantCommand::OpenUrlInChrome {
                    label: label.into(),
                    url: url.into(),
                });
            }
        }
        let apps: &[(&[&str], &str, &str)] = &[
            (&["vscode", "vs code"], "VS Code", "code"),
            (&["claude", "cloude"], "Claude", "claude"),
            (&["antigravity", "agy"], "Antigravity", "antigravity"),
            (&["notepad", "anteckningar"], "Notepad", "notepad.exe"),
            (&["kalkylator", "miniräknare", "calculator"], "Kalkylatorn", "calc.exe"),
            (&["chrome", "webbläsare"], "Chrome", "chrome.exe"),
            (&["utforskaren", "explorer"], "Utforskaren", "explorer.exe"),
            (&["terminal", "powershell"], "Windows Terminal", "wt.exe"),
            (&["spotify", "musik"], "Spotify", "spotify.exe"),
        ];
        for &(keys, label, exe) in apps {
            if keys.iter().any(|k| low.contains(k)) {
                return Some(InstantCommand::LaunchApp {
                    app_name: label.into(),
                    exe: exe.into(),
                });
            }
        }
        // Word-bounded Steam game aliases (never hijacks "open vscode" -> Call of Duty or "open my repo" -> R.E.P.O.!)
        let norm_words: String = low
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect();
        let norm_padded = format!(" {} ", norm_words.split_whitespace().collect::<Vec<_>>().join(" "));
        let steam_aliases: &[(&[&str], &str)] = &[
            (&[" counter strike ", " cs2 ", " csgo ", " cs "], "Counter-Strike 2"),
            (&[" baldur ", " baldurs gate ", " bg3 "], "Baldur's Gate 3"),
            (&[" rainbow six ", " siege ", " r6 "], "Tom Clancy's Rainbow Six Siege"),
            (&[" marvel rivals "], "Marvel Rivals"),
            (&[" the finals "], "THE FINALS"),
            (&[" battlefield 6 ", " bf6 "], "Battlefield 6"),
            (&[" call of duty ", " cod ", " warzone "], "Call of Duty"),
            (&[" r e p o "], "R.E.P.O."),
            (&[" splitgate "], "SPLITGATE"),
            (&[" it takes two "], "It Takes Two"),
            (&[" unturned "], "Unturned"),
        ];
        for &(keys, game_name) in steam_aliases {
            if keys.iter().any(|k| norm_padded.contains(k)) {
                return Some(InstantCommand::LaunchSteamGame {
                    game: game_name.into(),
                });
            }
        }
        if norm_padded.contains(" steam ") {
            return Some(InstantCommand::LaunchApp {
                app_name: "Steam".into(),
                exe: "steam".into(),
            });
        }
    }

    // Media & volume control (sends real Windows VK_MEDIA_* / VK_VOLUME_* keys!)
    if low.contains("pausa musik") || low.contains("pausa vlc") || low.contains("spela musik") || low == "pausa" || low == "fortsätt spela" {
        return Some(InstantCommand::MediaControl { action: "play_pause".into() });
    }
    if low.contains("nästa låt") || low.contains("byt låt") || low.contains("next track") {
        return Some(InstantCommand::MediaControl { action: "next_track".into() });
    }
    if low.contains("förra låten") || low.contains("föregående låt") || low.contains("previous track") {
        return Some(InstantCommand::MediaControl { action: "prev_track".into() });
    }
    if low.contains("höj volymen") || low.contains("volume up") {
        return Some(InstantCommand::MediaControl { action: "volume_up".into() });
    }
    if low.contains("sänk volymen") || low.contains("volume down") {
        return Some(InstantCommand::MediaControl { action: "volume_down".into() });
    }
    if low.contains("stäng av ljudet") || low.contains("muta ljudet") || low == "mute" {
        return Some(InstantCommand::MediaControl { action: "volume_mute".into() });
    }

    None
}

pub fn format_instant_time(lang: Language) -> String {
    let now = Local::now();
    match lang {
        Language::Swedish => format!("Klockan är {}.", now.format("%H:%M")),
        Language::English => format!("It's {}.", now.format("%H:%M")),
    }
}

pub fn apply_slider_delta(sliders: &mut PersonalitySliders, name: &str, delta: i8) {
    let apply = |v: &mut u8| {
        let next = (*v as i16 + delta as i16).clamp(0, 100) as u8;
        *v = next;
    };
    match name {
        "behaglig" => apply(&mut sliders.behaglig),
        "bestamd" => apply(&mut sliders.bestamd),
        "flortig" => apply(&mut sliders.flortig),
        "sexig" => apply(&mut sliders.sexig),
        "rolig" => apply(&mut sliders.rolig),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_path_handles_leading_spaces_swedish_and_unicode_case_expansion() {
        assert_eq!(
            match_instant_command("    lär dig säga Notepad"),
            Some(InstantCommand::LearnWordFromMic { word: "Notepad".into() })
        );
        assert_eq!(
            match_instant_command(" öppna Notepad och skriv Hej från SOL v2"),
            Some(InstantCommand::OpenAndType {
                app: "Notepad".into(),
                text: "Hej från SOL v2".into(),
            })
        );
        // Turkish capital I with dot (`İ`) expands byte length on `.to_lowercase()` — MUST NOT panic!
        assert_eq!(
            match_instant_command("  Hej Sol, uttala İPad som aj-päd FRÅN OCH MED NU!"),
            Some(InstantCommand::LearnPronunciation {
                word: "İPad".into(),
                spoken: "aj-päd".into(),
            })
        );
        assert_eq!(
            match_instant_command("   kom ihåg att jag gillar kaffe."),
            Some(InstantCommand::LearnPreference { rule: "jag gillar kaffe".into() })
        );
        // Standalone explicit language switch triggers L0; bundled question passes through!
        assert_eq!(
            match_instant_command("Hej Sol, prata svenska!"),
            Some(InstantCommand::SwitchLanguage(Language::Swedish))
        );
        assert_eq!(
            match_instant_command("Switch to English please."),
            Some(InstantCommand::SwitchLanguage(Language::English))
        );
        assert_eq!(
            match_instant_command("Answer in English"),
            Some(InstantCommand::SwitchLanguage(Language::English))
        );
        assert_eq!(
            match_instant_command("Answer in Swedish"),
            Some(InstantCommand::SwitchLanguage(Language::Swedish))
        );
        assert_eq!(
            match_instant_command("Don't speak Swedish"),
            None
        );
        assert_eq!(
            match_instant_command("Switch to English and answer: what is your name?"),
            None
        );
        assert_eq!(
            match_instant_command("Switch to Swedish, what's the weather."),
            None
        );
        assert_eq!(
            match_instant_command("Speak English, explain Rust"),
            None
        );
        // Natural conversational sentences MUST NEVER be hijacked by L0 fast paths!
        assert_eq!(match_instant_command("Why is SOL slower than ChatGPT?"), None);
        assert_eq!(match_instant_command("Hur mår du ikväll Sol?"), None);
        assert_eq!(match_instant_command("How does bilingual ASR work?"), None);
        assert_eq!(match_instant_command("Why didn't Chrome open earlier?"), None);
        assert_eq!(match_instant_command("Hur fungerar inkognito-läget i Chrome?"), None);
        assert_eq!(match_instant_command("Jag vill ha en lugnare kväll och prata om Pane"), None);
        assert_eq!(match_instant_command("Kom ihåg att vi pratade om Pane igår, vad sa vi om WebSockets?"), None);
        // Crisp English WiZ commands work silently at L0
        assert!(matches!(
            match_instant_command("Turn off the desk lamp"),
            Some(InstantCommand::WizLights { target, on: false, .. }) if target == "desk_lamp"
        ));
        // Steam & PTT & Shortcut word-boundary safety: NEVER hijack VS Code, repos, or negative PTT!
        assert!(matches!(
            match_instant_command("open vscode"),
            Some(InstantCommand::LaunchApp { exe, .. }) if exe == "code"
        ));
        assert_eq!(match_instant_command("open my repo"), None);
        assert_eq!(match_instant_command("open teamspeak"), None);
        assert_eq!(
            match_instant_command("Starta CS."),
            Some(InstantCommand::LaunchSteamGame { game: "Counter-Strike 2".into() })
        );
        assert_eq!(
            match_instant_command("don't use push to talk"),
            Some(InstantCommand::TogglePtt { enable: false })
        );
        assert_eq!(
            match_instant_command("push to talk på"),
            Some(InstantCommand::TogglePtt { enable: true })
        );
        assert_eq!(
            match_instant_command("avbryt inspelning av snabbkommando"),
            Some(InstantCommand::ShortcutRecord { start: false })
        );
        assert_eq!(
            match_instant_command("öppna dagsplanen"),
            Some(InstantCommand::OpenVisualPlanBoard)
        );
        assert_eq!(
            match_instant_command("Planera min dag och summera nya mail"),
            None
        );
        assert_eq!(
            match_instant_command("Starta ett 25 minuters fokuspass"),
            Some(InstantCommand::StartFocusTimer { task: "Djupfokus".into(), minutes: 25 })
        );
        assert_eq!(
            match_instant_command("stoppa fokuspasset"),
            Some(InstantCommand::StopFocusTimer)
        );
        assert_eq!(
            match_instant_command("Avbryt fokuspasset"),
            Some(InstantCommand::StopFocusTimer)
        );
        assert_eq!(
            match_instant_command("Planera min dag med 3 fokuspass"),
            None
        );
    }
}
