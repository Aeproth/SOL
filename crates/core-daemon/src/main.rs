mod dpapi;
mod gpu_guard;
mod tasks;
mod tools;
mod verify;

use anyhow::Result;
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json};
use axum::routing::post;
use clap::{Parser, Subcommand};
use cognitive_router::CognitiveRouter;
use dpapi::DpapiVault;
use gpu_guard::sample_hardware_telemetry;
use integrations::WizController;
use memory_graph::SolMemoryStore;
use mimalloc::MiMalloc;
use pwa_mobile::{build_pwa_router, generate_session_pin, render_terminal_qr, PwaAppState};
use tools::SolAgentRuntime;
use sol_types::{workspace_root, Language, PersonaConfig, SolConfig, SpeakerIdentity};
use std::io::{self, Write};
use std::sync::Arc;
use tracing_subscriber::EnvFilter;
use ui_overlay::{launch_sol_tui, SolDynamicIslandApp};

// High-performance Microsoft mimalloc global allocator (#469)
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

#[derive(Parser)]
#[command(name = "sol", version = "0.1.0", about = "SOL-OS — Local-First Rust Personal AI Companion")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Launch the full SOL-OS daemon (Local Mobile PWA + Router + Hardware Watchdog)
    Run,
    /// Launch the Apple-Minimalist Dynamic Island WGPU/egui Desktop Overlay
    Ui,
    /// Launch the ultra-light ratatui Terminal Control Deck
    Tui,
    /// Run 1-second hardware, VRAM, Gemini Voice, Ollama, WiZ & DPAPI self-diagnostics (#25, #495)
    Doctor,
    /// Linger Model Autopilot: analyze GPU/VRAM/RAM and recommend optimal local (PolyStrata) + cloud + Duplex models
    Autopilot,
    /// Interactive Windows DPAPI encrypted setup for optional Gemini/Gmail/Discord keys
    Setup,
    /// Enroll your own microphone voice for Biometric Voice Lock
    EnrollVoice,
    /// Send a live single turn to Sol (Ollama sol:latest / Gemini hybrid)
    Chat {
        message: Vec<String>,
        #[arg(long)]
        guest: Option<String>,
    },
    /// Execute the complete 6-Layer Live End-to-End Verification Suite (Phase 3)
    VerifyAll {
        #[arg(long)]
        json_out: Option<String>,
    },
    /// Run a live end-to-end latency benchmark (Gemini SSE + Gemini Streaming Voice)
    BenchVoice,
    /// Apply SOL-OS v3.5 Broadcast Voice Polish DSP to a WAV file (or run voice-lab self-check)
    PolishWav {
        #[arg(long)]
        input: String,
        #[arg(long)]
        output: String,
    },
    /// Normalize Swedish spoken text using SOL-OS v3.5 production `voice_bridge::sanitize_for_speech`
    NormalizeSpeech {
        text: String,
        #[arg(long, default_value = "sv")]
        lang: String,
    },
    /// Run pure-Rust voice subsystem self-checks (WebRTC AEC3 ERLE, Paralinguistics <10 ms, 4-way TurnJudge, Barge-In truncation)
    VoiceLabCheck,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();

    let cli = Cli::parse();
    let root = workspace_root();
    let cfg = SolConfig::load_from(root.join("config/sol.toml"))?;
    let persona_cfg = PersonaConfig::load_from(root.join("config/persona_config.toml"))?;
    let vault = DpapiVault::new(&root);
    let hw = sample_hardware_telemetry(&cfg.hardware, cfg.general.air_gap_offline);

    match cli.command {
        Commands::Autopilot => {
            println!("=== SOL + LINGER MODEL AUTOPILOT ===");
            println!(
                "Detected Hardware: {} ({} MiB VRAM total, {} MiB free) | {} GB RAM",
                hw.gpu_name, hw.vram_total_mib, hw.vram_free_mib, hw.ram_total_gb
            );
            let poly = cfg.linger.polystrata_endpoint.trim();
            let poly_slots = if !poly.is_empty() {
                let c = reqwest::Client::new();
                cognitive_router::ModelScheduler::probe_polystrata_slots(&c, poly).await
            } else {
                None
            };
            println!(
                "PolyStrata BYOK:   {} (slots={:?})",
                if poly.is_empty() { "(not configured — set [linger].polystrata_endpoint in config/sol.toml)" } else { poly },
                poly_slots
            );
            if hw.vram_total_mib >= 20_000 {
                println!("Recommended Local: Qwen4-35B-A3B UD-Q4_K_XL (256K BasinKV, ~131-191 tok/s) + local NVIDIA PersonaPlex-7B");
            } else if hw.vram_total_mib >= 8_000 && hw.ram_total_gb >= 32 {
                println!("Recommended Local: Inkling 2 Mini UD-Q3_K_XL (~50 tok/s) or Qwen4-35B-A3B UD-Q3_K_XL (BasinKV)");
                println!("Recommended Duplex: Gemini Live 1 / Duplex 1 (0 MiB local VRAM; PersonaPlex-7B needs 16-24 GB VRAM)");
            } else {
                println!("Recommended Brain: Gemini Cloud Brain (gemini-3.5-flash-lite, 0 MiB local VRAM) + Ollama sol:latest offline fallback");
                println!("Recommended Local (PolyStrata 8GB+16GB): Qwen4-35B-A3B UD-IQ2_XS (peak ~6.1 GiB VRAM) or Qwen3.5:4b");
                println!("Recommended Duplex: Gemini Live 1 (`gemini-live-1`, 0 MiB local VRAM) — PersonaPlex-7B needs 16-24 GB VRAM (remote/WSL2 adapter ready in config/sol.toml)");
            }
        }
        Commands::Doctor => {
            println!("=== SOL DOCTOR (1-Second Self-Diagnostics) ===");
            println!("Workspace:   {}", root.display());
            println!("GPU:         {} ({}/{} MiB used, {} MiB free, {}°C)", hw.gpu_name, hw.vram_used_mib, hw.vram_total_mib, hw.vram_free_mib, hw.gpu_temp_c);
            println!("RAM:         {:.1}/{} GB (Qwen4-35B-A3B 32GB ready: {})", hw.ram_used_gb, hw.ram_total_gb, hw.qwen4_35b_ready);
            println!("HW Mode:     {:?} (fullscreen_game={})", hw.recommended_mode, hw.fullscreen_game);
            let (prof_name, prof) = cfg.resolve_ollama_profile(hw.ram_total_gb);
            println!("Ollama Prof: {} -> chat={} vision={} ctx={}", prof_name, prof.chat_model, prof.vision_model, prof.num_ctx);
            println!(
                "Cloud Brain: prefer_cloud={} | gemini_enabled={} | models=[fast={}, balanced={}, deep={}] | timeout={}ms",
                cfg.router.prefer_cloud_brain,
                cfg.router.gemini.enabled,
                cfg.router.gemini.fast_model,
                cfg.router.gemini.balanced_model,
                cfg.router.gemini.deep_model,
                cfg.router.gemini.timeout_ms
            );
            println!(
                "Voice:       engine={} | response_mode={} | model={} | voice={}",
                cfg.voice.primary_engine,
                cfg.voice.response_mode,
                cfg.voice.gemini_tts_model,
                cfg.voice.gemini_voice_name
            );
            let persisted_lang = SolMemoryStore::open(root.join(&cfg.memory.redb_path), cfg.memory.forgetting_curve_half_life_days)
                .ok()
                .and_then(|m| m.get_meta("conversation_language"))
                .unwrap_or_else(|| "(live-locked or unset)".into());
            println!(
                "Language:    default_primary={} | secondary={} | auto_code_switch={} | persisted_redb={}",
                cfg.general.primary_language,
                cfg.general.secondary_language,
                cfg.general.auto_code_switch,
                persisted_lang
            );
            println!("Owner Lock:  enrolled={} (run `sol enroll-voice` for 10s mic enrollment)", root.join("assets/voice/owner_voiceprint.bin").exists());
            println!("DPAPI Keys:  GEMINI={} | GMAIL={} | DISCORD={}", vault.get_secret("GEMINI_API_KEY").is_some(), vault.get_secret("GMAIL_OAUTH_TOKEN").is_some(), vault.get_secret("DISCORD_BOT_TOKEN").is_some());
            if let Ok(wiz) = WizController::load_from(root.join("config/wiz_devices.toml"), cfg.integrations.wiz_udp_port) {
                for b in &wiz.devices.bulbs {
                    match wiz.get_pilot(&b.ip).await {
                        Ok(st) => println!("WiZ Bulb:    {} ({}) ONLINE ({:.1} ms)", b.name, b.ip, st.rtt_ms),
                        Err(e) => println!("WiZ Bulb:    {} ({}) OFFLINE ({})", b.name, b.ip, e),
                    }
                }
            }
        }
        Commands::Setup => {
            println!("=== SOL DPAPI ENCRYPTED SETUP (Zero Plaintext On Disk) ===");
            println!("Lämna tomt och tryck Enter för att hoppa över valfria nycklar.\n");
            for (env_key, label) in [
                ("GEMINI_API_KEY", "Gemini API-nyckel (valfri moln-acceleration)"),
                ("GMAIL_OAUTH_TOKEN", "Gmail OAuth2 Refresh Token (valfri)"),
                ("DISCORD_BOT_TOKEN", "Discord Bot Token (valfri mobil fjärrkontroll)"),
            ] {
                print!("{label} [{env_key}]: ");
                io::stdout().flush()?;
                let mut line = String::new();
                io::stdin().read_line(&mut line)?;
                let val = line.trim();
                if !val.is_empty() {
                    vault.store_secret(env_key, val)?;
                    println!("  -> Krypterad och sparad i Windows DPAPI!");
                }
            }
            println!("\nKlart! Valv: {}", vault.vault_path().display());
        }
        Commands::EnrollVoice => {
            println!("=== SOL BIOMETRIC VOICE LOCK ENROLLMENT (#603) ===");
            println!("Vi spelar in din egen röst i 10 sekunder via din standardmikrofon för lokal biometrisk röstverifiering.");
            let out_path = root.join("assets/voice/owner_voiceprint.bin");
            let devs = audio_engine::enumerate_audio_devices()?;
            if let Some(mic) = devs.iter().find(|d| d.is_input && d.is_default) {
                println!("Aktiv mikrofon: {} ({} Hz)", mic.name, mic.sample_rate);
            }
            println!("Prata normalt på svenska i 10 sekunder — inspelningen startar NU...");
            let (samples, sr) = audio_engine::record_microphone_mono(10)?;
            let peak = samples.iter().fold(0.0_f32, |a, &x| a.max(x.abs()));
            let rms = (samples.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>()
                / samples.len().max(1) as f64)
                .sqrt();
            let peak_db = 20.0 * (peak as f64 + 1e-12).log10();
            let rms_db = 20.0 * (rms + 1e-12).log10();
            println!(
                "Inspelat: {} samples @ {} Hz | peak={:.1} dBFS | rms={:.1} dBFS",
                samples.len(),
                sr,
                peak_db,
                rms_db
            );
            let mut lock = speech_gate::BiometricVoiceLock::new(cfg.speech_gate.biometric_similarity_threshold);
            lock.enroll_owner(&samples, sr, Some(&out_path))?;
            println!(
                "Klart! Din lokala röstprofil sparades till: {}",
                out_path.display()
            );
            // Also enroll 3D-Speaker CAM++ 512-dim CPU Voice ID (`data/owner_voice_campplus.json`, 0 MiB VRAM `--speaker-only`!)
            let enroll_wav = root.join("data/_owner_enroll.wav");
            if voice_bridge::write_pcm_wav(&enroll_wav, &samples, sr).is_ok() {
                let worker_py = root.join("workers/voicestudio-worker/.venv/Scripts/python.exe");
                let stt_script = root.join("workers/voicestudio-worker/stt_worker.py");
                match std::process::Command::new(&worker_py)
                    .env("SOL_ROOT", &root)
                    .arg(&stt_script)
                    .arg("--speaker-only")
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    Ok(mut child) => {
                        use std::io::{BufRead, BufReader};
                        if let (Some(mut cin), Some(cout)) = (child.stdin.take(), child.stdout.take()) {
                            let mut br = BufReader::new(cout);
                            let mut line = String::new();
                            let _ = br.read_line(&mut line); // ready
                            let req = serde_json::json!({"cmd": "enroll_speaker", "wav": enroll_wav.to_string_lossy()});
                            let _ = writeln!(cin, "{req}");
                            let _ = cin.flush();
                            line.clear();
                            let _ = br.read_line(&mut line);
                            let ok = serde_json::from_str::<serde_json::Value>(&line)
                                .ok()
                                .and_then(|v| v["ok"].as_bool())
                                .unwrap_or(false);
                            if ok {
                                println!("CPU Voice ID (3D-Speaker CAM++, 0 VRAM): registrerad! {}", line.trim());
                            } else {
                                eprintln!("VARNING: CAM++ Voice ID-registrering misslyckades: {}", line.trim());
                            }
                        }
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    Err(e) => eprintln!("VARNING: kunde inte starta CAM++ CPU-worker: {e}"),
                }
                let _ = std::fs::remove_file(&enroll_wav);
            }
        }
        Commands::Chat { message, guest } => {
            let text = message.join(" ");
            let mem = Arc::new(SolMemoryStore::open(root.join(&cfg.memory.redb_path), cfg.memory.forgetting_curve_half_life_days)?);
            let router = CognitiveRouter::new(&root, cfg, persona_cfg, mem, vault.get_secret("GEMINI_API_KEY"), hw.ram_total_gb)?;
            let speaker = match guest {
                Some(name) => SpeakerIdentity::Guest { name, session_id: uuid::Uuid::new_v4() },
                None => SpeakerIdentity::Owner,
            };
            let lang = if speaker.is_guest() {
                router.active_language()
            } else {
                router.resolve_turn_language(&text).0
            };
            let win_ctx = os_navigator::active_window_context();
            let (resp, _) = router.handle_turn(&text, &speaker, lang, &win_ctx, true).await?;
            println!("[{:?} | {} | lang={} | {:.1} ms]\n{}", resp.tier, resp.model_used, resp.language.iso_code(), resp.latency_ms, resp.display_markdown);
        }
        Commands::Ui => {
            SolDynamicIslandApp::launch(root.join("config/persona_config.toml"), persona_cfg)?;
        }
        Commands::Tui => {
            let lines = vec![
                format!("GPU: {} ({}/{} MiB VRAM, {}°C)", hw.gpu_name, hw.vram_used_mib, hw.vram_total_mib, hw.gpu_temp_c),
                format!("RAM: {:.1}/{} GB (Qwen4-35B-A3B 32GB ready: {})", hw.ram_used_gb, hw.ram_total_gb, hw.qwen4_35b_ready),
                format!("Mode: {:?}", hw.recommended_mode),
                format!("Sliders: Behaglig={}% Bestämd={}% Flörtig={}% Sexig={}% Rolig={}%",
                    persona_cfg.sliders.behaglig, persona_cfg.sliders.bestamd, persona_cfg.sliders.flortig, persona_cfg.sliders.sexig, persona_cfg.sliders.rolig),
            ];
            launch_sol_tui(lines)?;
        }
        Commands::Run => {
            let mem = Arc::new(SolMemoryStore::open(root.join(&cfg.memory.redb_path), cfg.memory.forgetting_curve_half_life_days)?);
            let gemini_key = vault
                .get_secret("GEMINI_API_KEY")
                .or_else(|| std::env::var("GEMINI_API_KEY").ok().filter(|s| !s.trim().is_empty()));
            let cloud_ready = gemini_key.is_some();
            let router = Arc::new(CognitiveRouter::new(&root, cfg.clone(), persona_cfg, mem, gemini_key, hw.ram_total_gb)?);
            let wiz = WizController::load_from(root.join("config/wiz_devices.toml"), cfg.integrations.wiz_udp_port).ok().map(Arc::new);
            let pin = generate_session_pin();
            let _ = std::fs::create_dir_all(root.join("data"));
            let _ = std::fs::write(root.join("data/.session_pin"), &pin);
            let pwa_url = format!("http://192.168.3.2:8080/?pin={pin}");
            println!("=== SOL-OS v4 SKYDIVE + GEMINI VOICE DAEMON RUNNING ===");
            println!("Mobile PWA (Direct LAN/Tailscale, 0 3rd-party): {pwa_url}");
            println!("One-Time Session PIN: {pin}");
            println!("Hotkeys: [Ctrl+Alt+Space] = Handy Push-to-Talk Diktering | [Pause / Ctrl+Shift+Space / Dubbel-Esc] = Globalt Nödstopp");
            println!("Cloud Brain (GEMINI_API_KEY): {}", if cloud_ready { "REDO (Gemini SSE + Gemini Voice, 0 MiB TTS VRAM!)" } else { "Avstängd (100% lokalt)" });
            println!("Response Mode: {} (voice={}) | Active Language: {}", router.active_response_mode().as_str(), router.active_gemini_voice_name(), router.active_language().iso_code());
            println!("{}", render_terminal_qr(&pwa_url));
            let state = Arc::new(PwaAppState {
                router: router.clone(),
                wiz: wiz.clone(),
                pin_token: pin.clone(),
                workspace_root: root.clone(),
                active_chrome_tab: parking_lot::RwLock::new(serde_json::json!({})),
                mobile_handoff_notes: parking_lot::RwLock::new(Vec::new()),
                ui_state: parking_lot::RwLock::new(serde_json::json!({
                    "state": "working",
                    "status_line": "Sol — Starting...",
                    "last_user": "",
                    "last_reply": "Loading DeepFilterNet3, Silero VAD, Smart-Turn v3.2 & faster-whisper...",
                    "streaming": false,
                    "active_tools": [],
                    "response_mode": router.active_response_mode().as_str(),
                    "active_language": router.active_language().iso_code(),
                    "gemini_voice": router.active_gemini_voice_name(),
                    "vram_used_mib": hw.vram_used_mib,
                    "vram_total_mib": hw.vram_total_mib,
                    "gpu_temp_c": hw.gpu_temp_c,
                })),
            });

            let bridge = Arc::new(voice_bridge::IceoryxVoiceBridge::new(&root)?);
            let vram_orch = gpu_guard::VramOrchestrator::new(cloud_ready);
            let (_prof_name, ollama_prof) = cfg.resolve_ollama_profile(hw.ram_total_gb);
            vram_orch.clone().spawn_watchdog(
                cfg.hardware.clone(),
                cfg.router.ollama.endpoint.clone(),
                ollama_prof.chat_model.clone(),
                bridge.clone(),
                state.clone(),
            );

            let agent = Arc::new(SolAgentRuntime::new(
                root.clone(),
                cfg.clone(),
                router.clone(),
                bridge.clone(),
                wiz.clone(),
                state.clone(),
                vram_orch.clone(),
            ));

            // If persisted mode on boot was Duplex, auto-start Duplex cleanly (or revert cleanly to Text on error!)
            if router.active_response_mode() == sol_types::ResponseMode::Duplex
                && let Err(e) = agent.start_duplex_mode()
            {
                eprintln!("[duplex] Auto-start on boot failed ({e}); reverting cleanly to Text mode.");
                let _ = router.set_response_mode(sol_types::ResponseMode::Text);
                agent.sync_linger_ui_state(None);
            }

            // Linger Proactive "Another Me" + Quiet Hours (22:00-08:00) + Agent Memory Consolidation loop
            {
                let pro_agent = agent.clone();
                tokio::spawn(async move {
                    let mut ticks = 0u64;
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                        ticks += 1;
                        let (q_start, q_end, dreaming_on) = {
                            let l = &pro_agent.cfg.read().linger;
                            (l.quiet_hours_start, l.quiet_hours_end, l.dreaming_enabled)
                        };
                        let hr = chrono::Timelike::hour(&chrono::Local::now());
                        if let Ok(due) = pro_agent.proactive.collect_due_wakes(q_start, q_end, hr)
                            && !due.is_empty()
                        {
                            for item in &due {
                                println!("[proactive] Wake fired -> Reminder: {} (urgent={})", item.title, item.urgent);
                            }
                            // Never leak raw reminder titles to unauthenticated `/api/ui-state`!
                            let badge = if due.len() == 1 {
                                "1 reminder due".to_string()
                            } else {
                                format!("{} reminders due", due.len())
                            };
                            pro_agent.sync_linger_ui_state(Some(&badge));
                        }
                        if dreaming_on
                            && ticks.is_multiple_of(15)
                            && let Ok(added) = pro_agent.agent_memory.consolidate()
                            && added > 0
                        {
                            println!("[agent-memory] Consolidated {added} new memories into summary.md");
                        }
                    }
                });
            }

            // Shared global hotkey state for Push-to-Talk (`Ctrl+Space`), cjpais/Handy Dictation (`Ctrl+Alt+Space`) & Global Panic Stop (`Pause` / `Ctrl+Shift+Space` / Double-Esc)
            let dictation_held = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let ptt_held = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let ptt_aborted = Arc::new(std::sync::atomic::AtomicBool::new(false));
            {
                let dict_flag = dictation_held.clone();
                let ptt_flag = ptt_held.clone();
                let ptt_abort_flag = ptt_aborted.clone();
                let hk_agent = agent.clone();
                std::thread::spawn(move || {
                    use windows::Win32::UI::Input::KeyboardAndMouse::{
                        GetAsyncKeyState, VK_CONTROL, VK_ESCAPE, VK_MENU, VK_PAUSE, VK_SHIFT, VK_SPACE,
                    };
                    fn parse_dict_hotkey(spec: &str) -> (bool, bool, bool, i32) {
                        let mut need_ctrl = false;
                        let mut need_alt = false;
                        let mut need_shift = false;
                        let mut main_vk: i32 = VK_SPACE.0 as i32;
                        for part in spec.split('+') {
                            match part.trim().to_ascii_lowercase().as_str() {
                                "ctrl" | "control" => need_ctrl = true,
                                "alt" => need_alt = true,
                                "shift" => need_shift = true,
                                "space" => main_vk = VK_SPACE.0 as i32,
                                s if s.len() == 1 => {
                                    main_vk = s.as_bytes()[0].to_ascii_uppercase() as i32;
                                }
                                _ => {}
                            }
                        }
                        if !need_ctrl && !need_alt && !need_shift {
                            need_ctrl = true;
                            need_alt = true;
                        }
                        (need_ctrl, need_alt, need_shift, main_vk)
                    }

                    let mut panic_was_down = false;
                    let mut esc_was_down = false;
                    let mut last_esc_tap: Option<std::time::Instant> = None;
                    let mut dict_key_was_down = false;
                    let mut toggle_active = false;
                    // Release-skew guard: after Ctrl+Alt+Space (Handy) or Ctrl+Shift+Space (Panic),
                    // block PTT until Space is released so releasing Alt/Shift 15 ms early never misfires PTT!
                    let mut ptt_blocked_until_space_up = false;
                    loop {
                        let (dict_hotkey, dict_toggle, ptt_hotkey) = {
                            let c = hk_agent.cfg.read();
                            (
                                c.dictation.hotkey.clone(),
                                c.dictation.mode.eq_ignore_ascii_case("toggle"),
                                c.speech_gate.push_to_talk_hotkey.clone(),
                            )
                        };
                        let (need_ctrl, need_alt, need_shift, main_vk) = parse_dict_hotkey(&dict_hotkey);
                        let (ptt_ctrl, ptt_alt, ptt_shift, ptt_vk) = {
                            let (mut c, mut a, mut s, mut vk) = (false, false, false, VK_SPACE.0 as i32);
                            for part in ptt_hotkey.split('+') {
                                match part.trim().to_ascii_lowercase().as_str() {
                                    "ctrl" | "control" => c = true,
                                    "alt" => a = true,
                                    "shift" => s = true,
                                    "space" => vk = VK_SPACE.0 as i32,
                                    ch if ch.len() == 1 => vk = ch.as_bytes()[0].to_ascii_uppercase() as i32,
                                    _ => {}
                                }
                            }
                            if !c && !a && !s {
                                c = true;
                            }
                            (c, a, s, vk)
                        };
                        unsafe {
                            let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                            let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                            let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                            let space = (GetAsyncKeyState(VK_SPACE.0 as i32) as u16 & 0x8000) != 0;
                            let pause = (GetAsyncKeyState(VK_PAUSE.0 as i32) as u16 & 0x8000) != 0;
                            let esc = (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0;
                            let main_down = (GetAsyncKeyState(main_vk) as u16 & 0x8000) != 0;
                            let ptt_down = (GetAsyncKeyState(ptt_vk) as u16 & 0x8000) != 0;

                            if !ptt_down && !space {
                                ptt_blocked_until_space_up = false;
                            }

                            // OpenUltron physical Double-Esc Panic Stop (2 Esc taps within 450 ms)
                            let mut double_esc_triggered = false;
                            if esc && !esc_was_down {
                                let now = std::time::Instant::now();
                                if last_esc_tap.is_some_and(|t| now.duration_since(t) <= std::time::Duration::from_millis(450)) {
                                    double_esc_triggered = true;
                                    last_esc_tap = None;
                                } else {
                                    last_esc_tap = Some(now);
                                }
                            }
                            esc_was_down = esc;

                            // Global Panic Stop (<20 ms): Pause OR Ctrl+Shift+Space OR Double-Esc
                            let panic_now = pause || (ctrl && shift && space) || double_esc_triggered;
                            if panic_now {
                                ptt_blocked_until_space_up = true;
                                ptt_abort_flag.store(true, std::sync::atomic::Ordering::Release);
                            }
                            if panic_now && !panic_was_down {
                                toggle_active = false;
                                dict_flag.store(false, std::sync::atomic::Ordering::Release);
                                ptt_flag.store(false, std::sync::atomic::Ordering::Release);
                                let ms = hk_agent.trigger_global_panic_stop();
                                println!("[hotkey] GLOBALT NÖDSTOPP utfört på {ms:.1} ms!");
                            }
                            panic_was_down = pause || (ctrl && shift && space);

                            // cjpais/Handy Dictation: honors configured hotkey + hold|toggle mode dynamically!
                            let dict_combo = main_down
                                && ctrl == need_ctrl
                                && alt == need_alt
                                && shift == need_shift;
                            if dict_combo {
                                ptt_blocked_until_space_up = true;
                                ptt_abort_flag.store(true, std::sync::atomic::Ordering::Release);
                            }
                            if dict_toggle {
                                if dict_combo && !dict_key_was_down {
                                    toggle_active = !toggle_active;
                                }
                                dict_flag.store(toggle_active, std::sync::atomic::Ordering::Release);
                            } else {
                                toggle_active = false;
                                dict_flag.store(dict_combo, std::sync::atomic::Ordering::Release);
                            }
                            dict_key_was_down = dict_combo;

                            // Push-to-Talk: honors configured `speech_gate.push_to_talk_hotkey` (default Ctrl+Space)
                            // with release-skew protection against Ctrl+Alt+Space (Handy) & Ctrl+Shift+Space (Panic)!
                            let ptt_now = !ptt_blocked_until_space_up
                                && ptt_down
                                && ctrl == ptt_ctrl
                                && alt == ptt_alt
                                && shift == ptt_shift;
                            ptt_flag.store(ptt_now, std::sync::atomic::Ordering::Release);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                });
            }

            // Real Win32 `RegisterHotKey` global quick-bar trigger (`Alt+Space`, fallback `Ctrl+Alt+K`)
            // Swallows keystroke cleanly so the active window's System Menu NEVER pops open!
            {
                let pal_agent = agent.clone();
                std::thread::spawn(move || {
                    use windows::Win32::UI::Input::KeyboardAndMouse::{
                        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL,
                        MOD_NOREPEAT, VK_SPACE,
                    };
                    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};
                    unsafe {
                        let registered = if RegisterHotKey(
                            None,
                            1,
                            HOT_KEY_MODIFIERS(MOD_ALT.0 | MOD_NOREPEAT.0),
                            VK_SPACE.0 as u32,
                        )
                        .is_ok()
                        {
                            println!("[hotkey] Snabbkommando registrerat (Win32 RegisterHotKey): Alt+Space -> fokusera Sol");
                            true
                        } else if RegisterHotKey(
                            None,
                            1,
                            HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0),
                            b'K' as u32,
                        )
                        .is_ok()
                        {
                            println!("[hotkey] Alt+Space upptaget — använder Ctrl+Alt+K -> fokusera Sol");
                            true
                        } else {
                            false
                        };
                        if !registered {
                            return;
                        }
                        let mut msg = MSG::default();
                        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                            if msg.message == WM_HOTKEY && msg.wParam.0 == 1 {
                                pal_agent.focus_input_seq.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                                pal_agent.sync_linger_ui_state(None);
                            }
                        }
                        let _ = UnregisterHotKey(None, 1);
                    }
                });
            }

            // Spawn 15s local-only Dayflow Activity + RAM ClipboardRing + Focus Timer UI ticker (0 cloud, 0 VRAM!)
            {
                let df_agent = agent.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                        let df = df_agent.dayflow.clone();
                        let cr = df_agent.clipboard_ring.clone();
                        // Acquire desktop input lane non-blockingly so ClipboardRing NEVER contends with Handy/Notepad/Discord paste!
                        let lane_opt = df_agent.desktop_input_lane.clone().try_lock_owned().ok();
                        let _ = tokio::task::spawn_blocking(move || {
                            df.sample_active_window(15);
                            if let Some(_lane_guard) = lane_opt {
                                cr.poll_once();
                            }
                        })
                        .await;
                        df_agent.sync_linger_ui_state(None);
                    }
                });
            }

            // Spawn Skydive Live Screen Frame Streaming loop (`input.video.append` on BOTH gemini-live-1 & gemini-live-duplex-1!)
            // Fail-closed privacy guard (blocks on password manager, password field, OR UIA timeout/error),
            // re-checks Air-Gap right before send, sets Duplex CaMeL taint BEFORE send, and writes off Tokio threads!
            {
                let scr_agent = agent.clone();
                tokio::spawn(async move {
                    use base64::Engine as _;
                    let mut last_hash: u64 = 0;
                    let mut last_rec_ui = false;
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                        // Keep `sol ui` `● Rec` badge synced even when 24-step cap auto-stops the recorder!
                        let cur_rec = scr_agent.shortcuts.is_recording();
                        if cur_rec != last_rec_ui {
                            last_rec_ui = cur_rec;
                            scr_agent.sync_linger_ui_state(None);
                        }
                        if !scr_agent.duplex.is_connected()
                            || !scr_agent.duplex.supports_video_stream()
                            || scr_agent.duplex_disallowed_by_air_gap()
                        {
                            last_hash = 0;
                            continue;
                        }
                        let capture_res = tokio::task::spawn_blocking(|| {
                            let is_pw_title = |t: &str| {
                                let l = t.to_lowercase();
                                l.contains("1password")
                                    || l.contains("bitwarden")
                                    || l.contains("keepass")
                                    || l.contains("lösenord")
                                    || l.contains("password")
                            };
                            let fg = os_navigator::active_window_context();
                            if is_pw_title(&fg.title)
                                || os_navigator::enumerate_visible_windows()
                                    .iter()
                                    .any(|w| is_pw_title(&w.title))
                            {
                                return Ok(None);
                            }
                            // Fail-closed privacy scan: if UIA errors OR hits 250ms watchdog (`fell_back_to_visual`)
                            // OR detects a password field, skip streaming the frame to Gemini Cloud!
                            match os_navigator::uia_sta::scan_foreground_quick(4, 24) {
                                Ok(s) if !s.fell_back_to_visual && !s.has_password_field => {}
                                _ => return Ok(None),
                            }
                            os_navigator::capture_fast_screen_jpeg_with_hash(0, 768).map(Some)
                        })
                        .await;
                        if let Ok(Ok(Some((jpeg, _w, _h, hash, _ms, _lbl)))) = capture_res
                            && hash != last_hash
                            && !jpeg.is_empty()
                        {
                            // Re-verify Air-Gap & connection AFTER ~300ms blocking capture before transmitting!
                            if !scr_agent.duplex.is_connected() || scr_agent.duplex_disallowed_by_air_gap() {
                                last_hash = 0;
                                continue;
                            }
                            last_hash = hash;
                            // Taint Duplex CaMeL BEFORE the desktop frame leaves for Gemini Cloud!
                            scr_agent.duplex_tainted.store(true, std::sync::atomic::Ordering::Release);
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
                            let dup = scr_agent.duplex.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                let _ = dup.send_screen_jpeg_b64(&b64);
                            })
                            .await;
                        }
                    }
                });
            }

            // Spawn the live hands-free + Ctrl+Space PTT + Handy Dictation Voice Loop sharing the exact same SolAgentRuntime
            let voice_agent = agent.clone();
            let voice_root = root.clone();
            let rt_handle = tokio::runtime::Handle::current();
            let dict_loop_flag = dictation_held.clone();
            let ptt_loop_flag = ptt_held.clone();
            let ptt_abort_loop_flag = ptt_aborted.clone();
            std::thread::spawn(move || {
                if let Err(e) = run_live_voice_loop(
                    voice_root,
                    voice_agent,
                    rt_handle,
                    dict_loop_flag,
                    ptt_loop_flag,
                    ptt_abort_loop_flag,
                    cloud_ready,
                ) {
                    eprintln!("[voice-loop] Error: {e}");
                }
            });

            // Mount `/api/live-turn`, `/api/dictate`, `/api/turn-check`, `/api/vram-status` onto live PWA server!
            #[derive(serde::Deserialize)]
            struct LiveTurnReq {
                text: String,
                #[serde(default)]
                play_audio: bool,
            }
            #[derive(serde::Deserialize)]
            struct DictateReq {
                text: String,
            }
            #[derive(serde::Deserialize)]
            struct TurnCheckReq {
                wav: String,
                #[serde(default)]
                verify_speaker: bool,
            }
            #[derive(serde::Deserialize)]
            struct VoiceIdReq {
                action: String, // "verify" | "enroll"
                wav: String,
            }
            #[derive(serde::Deserialize)]
            struct ScreenHintReq {
                title: String,
                tip: String,
                #[serde(default)]
                target_label: Option<String>,
                #[serde(default)]
                x: Option<i32>,
                #[serde(default)]
                y: Option<i32>,
                #[serde(default)]
                ttl_secs: Option<i64>,
            }
            fn check_pin(headers: &HeaderMap, pin: &str) -> bool {
                headers
                    .get("x-sol-pin")
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s == pin)
                    .unwrap_or(false)
            }
            async fn live_turn_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(req): Json<LiveTurnReq>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                // Simultaneous Write + Listen: if Duplex mode is active and this isn't a mode-switch/shutdown command,
                // send typed text immediately over the live full-duplex stream without blocking on `turn_lock`!
                let instant_check = cognitive_router::match_instant_command(&req.text);
                let is_control_cmd = matches!(
                    instant_check,
                    Some(
                        cognitive_router::InstantCommand::SwitchResponseMode(_)
                            | cognitive_router::InstantCommand::ShutdownSol
                            | cognitive_router::InstantCommand::GlobalPanicStop
                            | cognitive_router::InstantCommand::StopSpeaking
                            | cognitive_router::InstantCommand::MeetingControl { .. }
                            | cognitive_router::InstantCommand::ToggleAirGap { .. }
                            | cognitive_router::InstantCommand::TogglePtt { .. }
                            | cognitive_router::InstantCommand::ShortcutRecord { .. }
                            | cognitive_router::InstantCommand::SaveShortcut { .. }
                            | cognitive_router::InstantCommand::LaunchSteamGame { .. }
                            | cognitive_router::InstantCommand::OpenVisualPlanBoard
                            | cognitive_router::InstantCommand::StartFocusTimer { .. }
                            | cognitive_router::InstantCommand::StopFocusTimer
                    )
                );
                if agent.duplex.is_active() && agent.duplex_disallowed_by_air_gap() {
                    agent.duplex.stop();
                    if agent.router.active_response_mode() == sol_types::ResponseMode::Duplex {
                        let _ = agent.router.set_response_mode(sol_types::ResponseMode::Text);
                    }
                    agent.sync_linger_ui_state(None);
                }
                if agent.duplex.is_connected() && !is_control_cmd {
                    if !agent.duplex.supports_mid_session_text() {
                        return (
                            StatusCode::CONFLICT,
                            Json(serde_json::json!({
                                "ok": false,
                                "error": "Active Duplex backend is voice-only; speak directly or switch to gemini-live-1 / Text mode.",
                            })),
                        )
                            .into_response();
                    }
                    // Only arm `expect_interrupt` if the model is actively speaking right now!
                    let expect_interrupt = agent.duplex_model_speaking.load(std::sync::atomic::Ordering::Acquire);
                    *agent.duplex_last_user_text.write() = (req.text.clone(), expect_interrupt);
                    if let Err(e) = agent.duplex.send_text_immediate(&req.text) {
                        *agent.duplex_last_user_text.write() = (String::new(), false);
                        return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": e.to_string()}))).into_response();
                    }
                    agent.meetings.append_utterance("Levi (typed)", &req.text);
                    return Json(serde_json::json!({
                        "ok": true,
                        "duplex_injected": true,
                        "heard": req.text,
                        "reply_spoken": "(streamed live over Duplex)",
                        "model_used": "gemini-live-duplex",
                        "total_turn_ms": 1.0,
                    }))
                    .into_response();
                }
                // In standard Text/Voice mode, typing while Sol is speaking interrupts playback immediately!
                audio_engine::request_audio_stop();
                match agent.process_live_turn(&req.text, req.play_audio).await {
                    Ok(out) => {
                        let tool_names: Vec<&str> = out.tools_executed.iter().map(|t| t.tool.as_str()).collect();
                        println!(
                            "[LATENCY] live_turn | model={} | lang={} | silent={} | earcon={:?} | llm_first_token={:.0}ms | llm_total={:.0}ms | tts_first_audio={:.0}ms | TOTAL={:.0}ms | tools={:?} | voice={}@{}x/{}steps",
                            out.model_used,
                            out.active_language,
                            out.silent_action,
                            out.earcon_played,
                            out.llm_first_token_ms,
                            out.llm_total_ms,
                            out.tts_first_audio_ms,
                            out.total_turn_ms,
                            tool_names,
                            out.voice_state.ref_name(),
                            out.voice_state.speed,
                            out.voice_state.num_steps
                        );
                        Json(out).into_response()
                    }
                    Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": e.to_string()}))).into_response(),
                }
            }
            async fn dictate_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(req): Json<DictateReq>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let text = req.text;
                let _lane = agent.desktop_input_lane.lock().await;
                let agent_bg = agent.clone();
                match tokio::task::spawn_blocking(move || agent_bg.execute_handy_dictation(&text)).await {
                    Ok(Ok(out)) => {
                        println!(
                            "[LATENCY] handy_dictate | pasted={} | clipboard_restored={} | elapsed={:.1}ms | text='{}'",
                            out.pasted, out.clipboard_restored, out.elapsed_ms, out.cleaned_text
                        );
                        Json(out).into_response()
                    }
                    Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": e.to_string()}))).into_response(),
                    Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": e.to_string()}))).into_response(),
                }
            }
            async fn turn_check_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(req): Json<TurnCheckReq>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let (eot_th, cam_th) = {
                    let sg = &agent.cfg.read().speech_gate;
                    (sg.eot_threshold, sg.campplus_similarity_threshold)
                };
                // Reuse the SINGLE warm stt_worker (0 extra VRAM, Smart-Turn v3.2 + optional CAM++ Voice ID!)
                let payload = serde_json::json!({
                    "cmd": "analyze_turn",
                    "wav": req.wav,
                    "eot_threshold": eot_th,
                    "verify_speaker": req.verify_speaker,
                    "sv_threshold": cam_th
                });
                let res = tokio::time::timeout(
                    std::time::Duration::from_secs(15),
                    tokio::task::spawn_blocking(move || agent.call_warm_stt(&payload)),
                )
                .await;
                match res {
                    Ok(Ok(Ok(val))) => Json(val).into_response(),
                    Ok(Ok(Err(e))) => (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({"error": e.to_string()}))).into_response(),
                    _ => (StatusCode::GATEWAY_TIMEOUT, Json(serde_json::json!({"error": "turn-check timed out"}))).into_response(),
                }
            }
            async fn voice_id_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(req): Json<VoiceIdReq>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let cmd = match req.action.as_str() {
                    "enroll" => "enroll_speaker",
                    _ => "verify_speaker",
                };
                let threshold = agent.cfg.read().speech_gate.campplus_similarity_threshold;
                let payload = serde_json::json!({"cmd": cmd, "wav": req.wav, "threshold": threshold});
                let res = tokio::time::timeout(
                    std::time::Duration::from_secs(15),
                    tokio::task::spawn_blocking(move || agent.call_warm_stt(&payload)),
                )
                .await;
                match res {
                    Ok(Ok(Ok(val))) => Json(val).into_response(),
                    Ok(Ok(Err(e))) => (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({"error": e.to_string()}))).into_response(),
                    _ => (StatusCode::GATEWAY_TIMEOUT, Json(serde_json::json!({"error": "voice-id timed out"}))).into_response(),
                }
            }
            async fn screen_hint_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(req): Json<ScreenHintReq>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let ttl = req.ttl_secs.unwrap_or(10).clamp(2, 30);
                let ann = sol_types::ScreenAnnotation {
                    title: req.title,
                    tip: req.tip,
                    target_label: req.target_label.unwrap_or_default(),
                    x: req.x,
                    y: req.y,
                    expires_epoch_ms: chrono::Utc::now().timestamp_millis() + ttl * 1000,
                };
                agent.set_screen_annotation(ann.clone());
                Json(serde_json::json!({"ok": true, "annotation": ann})).into_response()
            }
            #[derive(serde::Deserialize)]
            struct ResponseModeReq {
                mode: String,
                #[serde(default)]
                voice_name: Option<String>,
            }
            #[derive(serde::Deserialize)]
            struct LanguageReq {
                lang: String,
            }
            async fn response_mode_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(req): Json<ResponseModeReq>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let Some(mode) = sol_types::ResponseMode::from_str_loose(&req.mode) else {
                    return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "mode must be 'text', 'voice', or 'duplex'"}))).into_response();
                };
                if let Err(e) = agent.router.set_response_mode(mode) {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": e.to_string()}))).into_response();
                }
                let mut duplex_note = String::new();
                if mode == sol_types::ResponseMode::Duplex {
                    match agent.start_duplex_mode() {
                        Ok(n) => duplex_note = n,
                        Err(e) => {
                            let still_duplex = agent.router.active_response_mode() == sol_types::ResponseMode::Duplex;
                            if still_duplex {
                                let _ = agent.router.set_response_mode(sol_types::ResponseMode::Text);
                                agent.sync_linger_ui_state(Some("Duplex unavailable"));
                            } else {
                                agent.sync_linger_ui_state(None);
                            }
                            let actual_mode = agent.router.active_response_mode();
                            let voice_now = agent.router.active_gemini_voice_name();
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(serde_json::json!({
                                    "ok": false,
                                    "error": e.to_string(),
                                    "response_mode": actual_mode.as_str(),
                                    "gemini_voice": voice_now,
                                })),
                            )
                                .into_response();
                        }
                    }
                } else {
                    agent.duplex.stop();
                    agent.sync_linger_ui_state(None);
                }
                if let Some(vn) = req.voice_name.as_deref() {
                    agent.router.set_gemini_voice_name(vn);
                }
                // Read authoritative live mode (never overwrite an asynchronous Duplex disconnect fallback with stale `mode`!)
                let actual_mode = agent.router.active_response_mode();
                let voice_now = agent.router.active_gemini_voice_name();
                if let Some(obj) = agent.pwa_state.ui_state.write().as_object_mut() {
                    obj.insert("response_mode".into(), serde_json::json!(actual_mode.as_str()));
                    obj.insert("gemini_voice".into(), serde_json::json!(voice_now));
                }
                Json(serde_json::json!({
                    "ok": true,
                    "response_mode": actual_mode.as_str(),
                    "gemini_voice": voice_now,
                    "duplex": duplex_note,
                }))
                .into_response()
            }
            async fn language_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(req): Json<LanguageReq>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let Some(lang) = Language::from_code(&req.lang) else {
                    return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "lang must be 'en' or 'sv'"}))).into_response();
                };
                if let Err(e) = agent.router.set_active_language(lang) {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": e.to_string()}))).into_response();
                }
                if let Some(obj) = agent.pwa_state.ui_state.write().as_object_mut() {
                    obj.insert("active_language".into(), serde_json::json!(lang.iso_code()));
                }
                Json(serde_json::json!({
                    "ok": true,
                    "active_language": lang.iso_code(),
                }))
                .into_response()
            }
            async fn vram_status_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let (hw_cfg, prefer_cloud) = {
                    let c = agent.cfg.read();
                    (c.hardware.clone(), c.router.prefer_cloud_brain)
                };
                let Ok(tel) = tokio::task::spawn_blocking(move || gpu_guard::sample_hardware_telemetry(&hw_cfg, false)).await else {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": "telemetry failed"}))).into_response();
                };
                let vs = agent.bridge.current_voice_state();
                Json(serde_json::json!({
                    "hardware": tel,
                    "voice_state": vs,
                    "active_tts_engine": "gemini-3.8-flash-lite-tts",
                    "gemini_voice": agent.router.active_gemini_voice_name(),
                    "response_mode": agent.router.active_response_mode().as_str(),
                    "active_language": agent.router.active_language().iso_code(),
                    "prefer_cloud_brain": prefer_cloud,
                    "cloud_brain_ready": agent.vram_orch.cloud_brain_ready.load(std::sync::atomic::Ordering::Acquire),
                    "game_mode_active": agent.vram_orch.game_mode_active.load(std::sync::atomic::Ordering::Acquire),
                }))
                .into_response()
            }

            async fn wiki_get_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let pages: Vec<serde_json::Value> = agent
                    .wiki
                    .list_pages()
                    .into_iter()
                    .map(|(k, slug, p)| serde_json::json!({ "kind": k.label(), "slug": slug, "path": p.to_string_lossy() }))
                    .collect();
                Json(serde_json::json!({ "ok": true, "pages": pages })).into_response()
            }
            async fn wiki_post_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(body): Json<serde_json::Value>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let action = body["action"].as_str().unwrap_or("search");
                let rec = if action == "upsert" {
                    agent.execute_tool_with_ui("wiki_upsert", &body, false).await
                } else {
                    agent.execute_tool_with_ui("wiki_search", &body, false).await
                };
                let ok = !rec.result.starts_with("Verktygsfel");
                Json(serde_json::json!({ "ok": ok, "result": rec.result, "ms": rec.elapsed_ms })).into_response()
            }
            async fn tasks_get_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                Json(serde_json::json!({
                    "ok": true,
                    "running": agent.tasks.running_count(),
                    "tasks": agent.tasks.list_tasks(),
                }))
                .into_response()
            }
            async fn tasks_post_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(body): Json<serde_json::Value>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let tool = if body["action"].as_str() == Some("team") { "team_collaborate" } else { "delegate_task" };
                let rec = agent.execute_tool_with_ui(tool, &body, false).await;
                let ok = !rec.result.starts_with("Verktygsfel");
                Json(serde_json::json!({ "ok": ok, "result": rec.result, "ms": rec.elapsed_ms })).into_response()
            }
            async fn proactive_get_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                Json(serde_json::json!({
                    "ok": true,
                    "items": agent.proactive.load_items(),
                    "guideline": agent.proactive.load_guideline(),
                    "meeting_recording": agent.meetings.is_recording(),
                }))
                .into_response()
            }
            async fn proactive_post_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(body): Json<serde_json::Value>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let rec = agent.execute_tool_with_ui("tracking_items", &body, false).await;
                let ok = !rec.result.starts_with("Verktygsfel");
                Json(serde_json::json!({ "ok": ok, "result": rec.result, "ms": rec.elapsed_ms })).into_response()
            }
            async fn duplex_get_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                Json(serde_json::json!({ "ok": true, "duplex": agent.duplex.status() })).into_response()
            }
            async fn ptt_post_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(body): Json<serde_json::Value>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let next = body["enabled"]
                    .as_bool()
                    .unwrap_or_else(|| !agent.ptt_enabled.load(std::sync::atomic::Ordering::Acquire));
                agent.ptt_enabled.store(next, std::sync::atomic::Ordering::Release);
                agent.sync_linger_ui_state(None);
                Json(serde_json::json!({ "ok": true, "ptt_enabled": next })).into_response()
            }
            async fn shortcuts_get_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                Json(serde_json::json!({
                    "ok": true,
                    "recording": agent.shortcuts.is_recording(),
                    "shortcuts": agent.shortcuts.list_shortcuts(),
                }))
                .into_response()
            }
            async fn shortcuts_post_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(body): Json<serde_json::Value>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                // Clear any stale Panic Stop flag so user-triggered UI/API shortcut runs succeed cleanly!
                agent.panic_stop_flag.store(false, std::sync::atomic::Ordering::Release);
                let rec = agent.execute_tool_with_ui("shortcut_trainer", &body, false).await;
                let ok = !rec.result.starts_with("Verktygsfel");
                Json(serde_json::json!({ "ok": ok, "result": rec.result, "ms": rec.elapsed_ms })).into_response()
            }
            async fn plan_get_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let (date, total_seconds, categories) = agent.dayflow.stats();
                Json(serde_json::json!({
                    "ok": true,
                    "plan": agent.planner.get(),
                    "activity": {
                        "date": date,
                        "total_seconds": total_seconds,
                        "categories": categories,
                    }
                }))
                .into_response()
            }
            async fn plan_post_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(body): Json<serde_json::Value>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let rec = agent.execute_tool_with_ui("visual_planner", &body, false).await;
                let ok = !rec.result.starts_with("Verktygsfel");
                Json(serde_json::json!({ "ok": ok, "result": rec.result, "ms": rec.elapsed_ms, "plan": agent.planner.get() })).into_response()
            }
            async fn plan_toggle_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
                Json(body): Json<serde_json::Value>,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let kind = body["kind"].as_str().unwrap_or("block");
                let id = body["id"].as_str().unwrap_or("");
                let st = body["status"].as_str();
                let res = if kind == "node" {
                    agent.planner.toggle_node_status(id, st)
                } else {
                    agent.planner.set_block_status(id, st)
                };
                agent.sync_linger_ui_state(None);
                match res {
                    Ok(Some(plan)) => Json(serde_json::json!({ "ok": true, "plan": plan })).into_response(),
                    Ok(None) => (StatusCode::NOT_FOUND, Json(serde_json::json!({ "ok": false, "error": "Item not found" }))).into_response(),
                    Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))).into_response(),
                }
            }
            async fn plan_exchange_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                Json(body): Json<serde_json::Value>,
            ) -> impl IntoResponse {
                let code = body["code"].as_str().unwrap_or("");
                if agent.redeem_board_exchange_code(code) {
                    Json(serde_json::json!({ "ok": true, "pin": pin })).into_response()
                } else {
                    (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "ok": false, "error": "Invalid or expired code" }))).into_response()
                }
            }
            async fn skills_get_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let (skills, lessons) = agent.skills.list_all();
                Json(serde_json::json!({ "ok": true, "skills": skills, "lessons": lessons })).into_response()
            }
            async fn activity_get_handler(
                AxumState((agent, pin)): AxumState<(Arc<SolAgentRuntime>, String)>,
                headers: HeaderMap,
            ) -> impl IntoResponse {
                if !check_pin(&headers, &pin) {
                    return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "Invalid X-Sol-Pin"}))).into_response();
                }
                let (date, total_seconds, categories) = agent.dayflow.stats();
                Json(serde_json::json!({ "ok": true, "date": date, "total_seconds": total_seconds, "categories": categories })).into_response()
            }

            let app = build_pwa_router(state).merge(
                axum::Router::new()
                    .route("/api/live-turn", post(live_turn_handler))
                    .route("/api/response-mode", post(response_mode_handler))
                    .route("/api/language", post(language_handler))
                    .route("/api/dictate", post(dictate_handler))
                    .route("/api/turn-check", post(turn_check_handler))
                    .route("/api/voice-id", post(voice_id_handler))
                    .route("/api/screen-hint", post(screen_hint_handler))
                    .route("/api/vram-status", axum::routing::get(vram_status_handler))
                    .route("/api/wiki", axum::routing::get(wiki_get_handler).post(wiki_post_handler))
                    .route("/api/tasks", axum::routing::get(tasks_get_handler).post(tasks_post_handler))
                    .route("/api/proactive", axum::routing::get(proactive_get_handler).post(proactive_post_handler))
                    .route("/api/duplex", axum::routing::get(duplex_get_handler))
                    .route("/api/ptt", post(ptt_post_handler))
                    .route("/api/shortcuts", axum::routing::get(shortcuts_get_handler).post(shortcuts_post_handler))
                    .route("/api/plan", axum::routing::get(plan_get_handler).post(plan_post_handler))
                    .route("/api/plan/toggle", post(plan_toggle_handler))
                    .route("/api/plan/exchange", post(plan_exchange_handler))
                    .route("/api/skills", axum::routing::get(skills_get_handler))
                    .route("/api/activity", axum::routing::get(activity_get_handler))
                    .with_state((agent, pin)),
            );
            let listener = tokio::net::TcpListener::bind(&cfg.integrations.pwa_bind).await?;
            axum::serve(listener, app).await?;
        }
        Commands::VerifyAll { json_out } => {
            let report = verify::run_full_6_layer_verification(&root).await?;
            let json = serde_json::to_string_pretty(&report)?;
            if let Some(p) = json_out {
                std::fs::write(&p, &json)?;
            }
            println!("{json}");
            if !report.all_passed {
                std::process::exit(1);
            }
        }
        Commands::BenchVoice => {
            run_voice_latency_benchmark(&root, cfg, persona_cfg, hw.ram_total_gb).await?;
        }
        Commands::PolishWav { input, output } => {
            let (mono, sr) = audio_engine::read_wav_mono(std::path::Path::new(&input))?;
            let polished = audio_engine::polish_broadcast_voice(
                &mono,
                sr,
                cfg.voice.target_lufs,
                cfg.voice.true_peak_ceiling_db,
                cfg.audio.master_room_reverb_mix.min(0.015),
            );
            voice_bridge::write_pcm_wav(std::path::Path::new(&output), &polished, sr)?;
            let lufs = audio_engine::measure_lufs_k_weighted(&polished, sr);
            println!("{}", serde_json::json!({"ok": true, "lufs": lufs, "samples": polished.len(), "sr": sr}));
        }
        Commands::NormalizeSpeech { text, lang } => {
            let pron_path = root.join("config/pronunciation.toml");
            if pron_path.exists() {
                let _ = voice_bridge::reload_pronunciation_table(&pron_path);
            }
            let l = if lang.eq_ignore_ascii_case("en") { Language::English } else { Language::Swedish };
            let normalized = voice_bridge::sanitize_for_speech(&text, l);
            println!("{normalized}");
        }
        Commands::VoiceLabCheck => {
            // 1. Real Sonora WebRTC AEC3 ERLE check on 3s broadband speech-like echo
            let sr = 16000u32;
            let n = (sr as usize) * 3;
            let mut seed = 0x517c_c1b7_2722_0a95_u64;
            let mut lp = 0.0_f32;
            let far: Vec<f32> = (0..n)
                .map(|i| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    let w = (((seed >> 33) as f32) / (u32::MAX as f32)) * 2.0 - 1.0;
                    lp = 0.65 * lp + 0.35 * w;
                    let syl = 0.35 + 0.65 * (2.0 * std::f32::consts::PI * 3.8 * i as f32 / sr as f32).sin().abs();
                    (lp * syl * 0.45).clamp(-0.8, 0.8)
                })
                .collect();
            let mut mic = vec![0.0_f32; n];
            for i in 320..n {
                mic[i] = 0.55 * far[i - 320];
            }
            let mut aec = audio_engine::SonoraAec3::new(sr, sr, 20);
            let mut cleaned = Vec::with_capacity(n);
            for c in (0..n).step_by(160) {
                let e = (c + 160).min(n);
                aec.feed_render(&far[c..e]);
                cleaned.extend(aec.process_capture(&mic[c..e]));
            }
            let p_in: f32 = mic[(sr as usize * 2)..].iter().map(|x| x * x).sum();
            let p_out: f32 = cleaned[(sr as usize * 2)..].iter().map(|x| x * x).sum();
            let aec_erle_db = 10.0 * (p_in / p_out.max(1e-12)).log10();

            // 2. Paralinguistics <10 ms CPU check on synthetic speech-like signal + quiet whisper (0 external WAV files)
            let pros_ref = speech_gate::analyze_user_prosody(&far[..far.len().min(sr as usize * 3)], sr);
            let quiet_sig: Vec<f32> = (0..16000).map(|i| 0.002 * (2.0 * std::f32::consts::PI * 145.0 * i as f32 / 16000.0).sin()).collect();
            let pros_quiet = speech_gate::analyze_user_prosody(&quiet_sig, 16000);

            // 3. 4-Way TurnJudge + [avbruten här] truncation check
            let d_back = speech_gate::evaluate_turn_4way(true, "mm", 0.85, 0.68, 250, 0.0);
            let d_barge = speech_gate::evaluate_turn_4way(true, "Vänta lite, ändra det", 0.90, 0.68, 650, 0.0);
            let d_hes = speech_gate::evaluate_turn_4way(false, "Jag tänkte ehm...", 0.35, 0.68, 1500, 0.30);
            let d_fin = speech_gate::evaluate_turn_4way(false, "Vad är klockan?", 0.62, 0.68, 900, 0.05);
            let trunc = speech_gate::truncate_spoken_on_interrupt(
                &["Första meningen.".into()],
                Some(("Andra meningen har sex ord här.", 0.5)),
            );

            // 4. Barge-in 20 ms cosine fade-out check (0 click discontinuities!)
            let mut ramp: Vec<f32> = (0..2400).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 300.0 * i as f32 / 24000.0).sin()).collect();
            audio_engine::MasterVoiceChain::apply_barge_in_fade(&mut ramp, 20, 24000);
            let fade_clicks = ramp.windows(2).filter(|w| (w[1] - w[0]).abs() > 0.25).count();
            let fade_end_zero = ramp.last().copied().unwrap_or(1.0).abs() < 1e-6;

            let out = serde_json::json!({
                "ok": aec_erle_db > 15.0
                    && pros_ref.analysis_ms < 15.0
                    && pros_quiet.tone == sol_types::UserToneLabel::Quiet
                    && d_back == sol_types::TurnJudgeDecision::Backchannel
                    && d_barge == sol_types::TurnJudgeDecision::BargeIn
                    && d_hes == sol_types::TurnJudgeDecision::Hesitating
                    && d_fin == sol_types::TurnJudgeDecision::Finished
                    && trunc.contains("[avbruten här]")
                    && fade_clicks == 0
                    && fade_end_zero,
                "aec3_erle_db": (aec_erle_db * 100.0).round() / 100.0,
                "prosody_ref": pros_ref,
                "prosody_quiet_tone": pros_quiet.tone.as_str(),
                "turn_decisions": {
                    "backchannel": format!("{d_back:?}"),
                    "barge_in": format!("{d_barge:?}"),
                    "hesitating": format!("{d_hes:?}"),
                    "finished": format!("{d_fin:?}")
                },
                "interrupted_history": trunc,
                "barge_in_fade_clicks": fade_clicks,
                "barge_in_fade_end_zero": fade_end_zero
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
    }
    Ok(())
}

/// RAII guard ensuring spawned Python CUDA workers are ALWAYS terminated on early error/exit (0 leaked VRAM!).
struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Live Hands-Free Voice Loop wired end-to-end into `SolAgentRuntime` (Vision + Tools + Voice Tuning + Sentence Streaming):
/// WASAPI Mic -> VAD (500-580 ms) -> Hot CUDA faster-whisper (beam=1) ->
/// SolAgentRuntime (OpenSky-UIA + Ollama/Gemini Tools + L0 WiZ/VoiceTuning + Streaming) ->
/// OmniVoice CUDA / Kokoro CPU (iceoryx2) -> WASAPI Speakers!
fn run_live_voice_loop(
    root: std::path::PathBuf,
    agent: Arc<SolAgentRuntime>,
    rt: tokio::runtime::Handle,
    dictation_held: Arc<std::sync::atomic::AtomicBool>,
    ptt_held: Arc<std::sync::atomic::AtomicBool>,
    ptt_aborted: Arc<std::sync::atomic::AtomicBool>,
    cloud_ready: bool,
) -> Result<()> {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let cfg = agent.cfg.read().clone();
    let worker_py = root.join("workers/voicestudio-worker/.venv/Scripts/python.exe");
    let stt_script = root.join("workers/voicestudio-worker/stt_worker.py");

    // Configure runtime Broadcast Voice Polish & barge-in fade directly from `config/sol.toml`!
    audio_engine::configure_broadcast_dsp(audio_engine::BroadcastDspSettings {
        enabled: cfg.audio.master_eq_deesser,
        target_lufs: cfg.voice.target_lufs,
        true_peak_ceiling_db: cfg.voice.true_peak_ceiling_db,
        room_reverb_mix: cfg.audio.master_room_reverb_mix,
        barge_in_fade_ms: cfg.audio.barge_in_fade_ms,
    });

    // 1. Dual-Mode VRAM Profile:
    //    - Läge A (prefer_cloud_brain=true + gemini.enabled + GEMINI_API_KEY): Ollama unloaded -> CUDA STT `small` + OmniVoice Ultra (20 steps)!
    //    - Läge B (local Ollama backup): 0-VRAM CPU int8 STT `base` + OmniVoice Balanced (16 steps) strictly < 7 500 MiB!
    let use_cloud_ultra = cfg.router.prefer_cloud_brain
        && cfg.router.gemini.enabled
        && cloud_ready
        && !cfg.general.air_gap_offline;
    let stt_model_arg = if use_cloud_ultra { "small" } else { "base" };
    let stt_dev_env = if use_cloud_ultra { "cuda" } else { "cpu" };

    agent.set_ui_status("working", "Sol — Starting audio...", "Loading DeepFilterNet3, Silero VAD, Smart-Turn v3.2 & faster-whisper...");
    let mut stt_raw = Command::new(&worker_py)
        .env("SOL_ROOT", &root)
        .env("SOL_STT_DEVICE", stt_dev_env)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(&stt_script)
        .arg(stt_model_arg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stt_stdin = stt_raw.stdin.take().unwrap();
    let mut stt_stdout = BufReader::new(stt_raw.stdout.take().unwrap());
    let _stt_guard = ChildGuard(stt_raw);
    let mut ready_line = String::new();
    let _ = stt_stdout.read_line(&mut ready_line);
    println!("[voice-loop] Audio Intelligence Worker ready (profile={}): {}", if use_cloud_ultra { "cloud-skydive" } else { "local-balanced" }, ready_line.trim());
    agent.install_warm_stt(stt_stdin, stt_stdout);

    // NVIDIA G-Assist V2 engine-driven health ping verifying warm STT pipe is responsive
    if let Ok(ping_res) = agent.call_warm_stt(&serde_json::json!({"cmd": "ping"})) {
        println!("[voice-loop] STT Watchdog Ping OK: {}", ping_res);
    }

    // Direct Gemini Voice needs ZERO local TTS worker and 0 MiB local GPU VRAM!
    println!(
        "[voice-loop] Direct Gemini Voice ready (model={}, voice={}, mode={}, local_tts_vram=0 MiB)",
        cfg.voice.gemini_tts_model,
        agent.router.active_gemini_voice_name(),
        agent.router.active_response_mode().as_str()
    );

    // 3. Respect `router.prefer_cloud_brain` toggle: unload Ollama if Gemini Cloud Brain is enabled, else prewarm local `sol:latest`!
    if use_cloud_ultra {
        let (_pn, prof) = cfg.resolve_ollama_profile(16);
        rt.block_on(async {
            gpu_guard::VramOrchestrator::unload_ollama_model(&agent.http, &cfg.router.ollama.endpoint, &prof.chat_model).await;
        });
        println!("[voice-loop] Cloud Brain AKTIVT (prefer_cloud_brain=true + GEMINI_API_KEY) — Ollama urladdad för ~3.5 GB extra VRAM!");
    } else {
        agent.set_ui_status("working", "Sol — Värmer upp Sol-AI...", "Laddar sol:latest i VRAM (keep_alive=-1)...");
        let llm_prewarm_ms = rt.block_on(async { agent.router.prewarm_ollama().await.unwrap_or(-1.0) });
        println!("[voice-loop] Ollama sol:latest prewarmed (keep_alive=-1) in {llm_prewarm_ms:.0} ms");
    }

    // 4. Open live Windows WASAPI microphone stream (48 kHz shared with both Hands-Free AND Handy Dictation!)
    let (_mic_stream, mic_rx, mic_sr, mic_name) = audio_engine::start_mic_stream_mono()?;
    let vad_cmd_ms = cfg.speech_gate.vad_silence_cmd_ms.clamp(320, 600);
    let vad_sent_ms = cfg.speech_gate.vad_silence_sentence_ms.clamp(380, 620);
    println!(
        "[voice-loop] Live mic open: {mic_name} ({mic_sr} Hz) — AEC Echo Gate + DeepFilterNet + Silero VAD + Smart-Turn v3 + Handy PTT"
    );

    let mut vad = speech_gate::TwoStageVad::new(
        mic_sr,
        vad_cmd_ms,
        vad_sent_ms,
        cfg.speech_gate.vad_hesitation_ms,
    )
    .with_onset_ms(cfg.speech_gate.vad_onset_ms);
    let asd = Arc::new(parking_lot::Mutex::new(speech_gate::AddressedSpeechGate::new(
        cfg.speech_gate.wake_words.clone(),
        cfg.speech_gate.follow_up_window_secs,
        cfg.speech_gate.asd_min_confidence,
    )));
    let mut utt_buf: Vec<f32> = Vec::with_capacity(mic_sr as usize * 12);
    let mut dict_buf: Vec<f32> = Vec::with_capacity(mic_sr as usize * 20);
    let mut ptt_buf: Vec<f32> = Vec::with_capacity(mic_sr as usize * 20);
    // 120 ms pre-roll ring buffer so 65 ms asymmetric VAD onset NEVER clips initial consonants ("Hej Sol" -> "ej Sol")!
    let pre_roll_cap_samples = (mic_sr as usize * 120) / 1000;
    let mut pre_roll: std::collections::VecDeque<f32> = std::collections::VecDeque::with_capacity(pre_roll_cap_samples + 2048);
    let mut is_capturing = false;
    let mut was_dictating = false;
    let mut was_ptt = false;
    let mut smart_turn_extended = false;
    let mut smart_turn_deadline: Option<Instant> = None;
    // Active turn refcount (AtomicUsize instead of AtomicBool so preempted Turn 1 exiting NEVER clears busy while Turn 2 runs!)
    let turn_busy = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let last_reply = Arc::new(parking_lot::RwLock::new(
        "Redo. Håll Ctrl+Space (PTT) eller säg \"Hej Sol\".".to_string(),
    ));
    let utt_wav = root.join("data/_live_utt.wav");
    let dict_wav = root.join("data/_dictation.wav");
    let ptt_wav = root.join("data/_ptt_utt.wav");

    let mut aec3_render_sr = 48000u32;
    let mut aec3 = audio_engine::SonoraAec3::new(aec3_render_sr, mic_sr, 30);
    let mut barge_in_ms_acc = 0u64;
    let mut barge_in_gap_ms = 0u64;
    let mut barge_in_buf: Vec<f32> = Vec::with_capacity(mic_sr as usize * 2);

    // Clean post-AEC3 linear microphone gain boost (`+6 dB` = 2x default, clamped <=12 dB) so quiet speech
    // registers cleanly WITHOUT distorting WebRTC AEC3's linear adaptive echo canceller or barge-in floor!
    let mic_gain_db = cfg.speech_gate.mic_gain_db.clamp(0.0, 12.0);
    let mic_lin_gain = 10.0_f32.powf(mic_gain_db / 20.0);
    let boost_for_asr = |samples: &[f32]| -> Vec<f32> {
        if mic_lin_gain > 1.01 {
            samples.iter().map(|&s| (s * mic_lin_gain).clamp(-0.98, 0.98)).collect()
        } else {
            samples.to_vec()
        }
    };

    agent.set_ui_status("idle", "Sol — Ready", &last_reply.read());
    println!(
        "[voice-loop] SOL-OS Skydive LIVE & HOT! Post-AEC3 mic boost=+{mic_gain_db:.1} dB ({mic_lin_gain:.2}x) | Ctrl+Space PTT | Ctrl+Alt+Space Handy | WebRTC AEC3."
    );

    while let Ok(raw_chunk) = mic_rx.recv() {
        // Feed live WASAPI speaker far-end reference into pure-Rust WebRTC AEC3 continuously (supports 8-384 kHz)!
        let (far_samples, far_sr) = audio_engine::drain_far_end_samples();
        if !far_samples.is_empty() {
            if far_sr != aec3_render_sr && (8000..=384_000).contains(&far_sr) {
                aec3_render_sr = far_sr;
                aec3 = audio_engine::SonoraAec3::new(aec3_render_sr, mic_sr, 30);
            }
            aec3.feed_render(&far_samples);
        }
        // Keep `raw_chunk` strictly linear for WebRTC AEC3 & barge-in; apply boost ONLY to non-AEC ASR/VAD buffers!
        let chunk = boost_for_asr(&raw_chunk);

        // A. Built-in `cjpais/Handy` Dictation Mode (dynamic config read -> works even while Sol replies!)
        let dict_enabled = agent.cfg.read().dictation.enabled;
        let dict_now = dict_enabled && dictation_held.load(Ordering::Acquire);
        if dict_now {
            if !was_dictating {
                was_dictating = true;
                if was_ptt {
                    was_ptt = false;
                    ptt_buf.clear();
                    agent.ptt_active.store(false, Ordering::Release);
                    agent.sync_linger_ui_state(None);
                    // Unlatch PTT's audio stop ONLY if no preempted turn is still winding down!
                    if turn_busy.load(Ordering::Acquire) == 0 {
                        audio_engine::clear_audio_stop();
                        agent.panic_stop_flag.store(false, Ordering::Release);
                    }
                }
                is_capturing = false;
                smart_turn_extended = false;
                smart_turn_deadline = None;
                utt_buf.clear();
                dict_buf.clear();
                vad.reset();
                let _ = agent.play_earcon("ack_ok");
                agent.set_ui_status("listening", "Sol — Dikterar...", "Prata in din text...");
            }
            if dict_buf.len() < mic_sr as usize * 25 {
                dict_buf.extend_from_slice(&chunk);
            }
            continue;
        } else if was_dictating {
            was_dictating = false;
            if dict_buf.len() > (mic_sr as usize / 4) {
                agent.set_ui_status("thinking", "Sol — Dikterar (tolkar)...", "Städar & klistrar in...");
                let _ = voice_bridge::write_pcm_wav(&dict_wav, &dict_buf, mic_sr);
                dict_buf.clear();
                let dict_lang = agent.router.active_language().iso_code();
                let req = serde_json::json!({"cmd": "transcribe", "wav": dict_wav.to_string_lossy(), "lang": dict_lang, "denoise": true});
                match agent.call_warm_stt(&req) {
                    Ok(parsed) if parsed["ok"].as_bool() == Some(false) => {
                        eprintln!(
                            "[ASR] ERROR (handy-dictate stt_worker ok=false, lang={dict_lang}): {}",
                            parsed["error"].as_str().unwrap_or("unknown")
                        );
                        agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                    }
                    Ok(parsed) => {
                        let raw = parsed["text"].as_str().unwrap_or("").trim();
                        let clean_raw = speech_gate::filter_whisper_hallucination(raw);
                        if !clean_raw.is_empty() {
                            let _lane = rt.block_on(agent.desktop_input_lane.lock());
                            match agent.execute_handy_dictation(&clean_raw) {
                                Ok(o) => println!(
                                    "[handy-dictate] (lang={dict_lang}, {:.0}ms STT + {:.0}ms paste, clip_restored={}): \"{}\"",
                                    parsed["ms"].as_f64().unwrap_or(0.0),
                                    o.elapsed_ms,
                                    o.clipboard_restored,
                                    o.cleaned_text
                                ),
                                Err(e) => eprintln!("[handy-dictate] Error: {e}"),
                            }
                        } else {
                            agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                        }
                    }
                    Err(e) => {
                        eprintln!("[ASR] ERROR (handy-dictate stt_worker failed, lang={dict_lang}): {e}");
                        agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                    }
                }
            } else {
                dict_buf.clear();
                agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
            }
            continue;
        }

        // A2. Dedicated `Ctrl+Space` Push-to-Talk to Sol (0 ms VAD wait on release, skips wake-word gate!)
        let ptt_now = ptt_held.load(Ordering::Acquire);
        if ptt_now {
            if !was_ptt {
                was_ptt = true;
                ptt_aborted.store(false, Ordering::Release);
                is_capturing = false;
                smart_turn_extended = false;
                smart_turn_deadline = None;
                utt_buf.clear();
                ptt_buf.clear();
                vad.reset();
                // Pressing Ctrl+Space cleanly interrupts any in-flight turn or Duplex playback so audio never overlaps!
                agent.panic_stop_flag.store(true, Ordering::Release);
                audio_engine::request_audio_stop();
                if agent.duplex.is_active() {
                    agent.duplex.stop();
                    if agent.router.active_response_mode() == sol_types::ResponseMode::Duplex {
                        let _ = agent.router.set_response_mode(sol_types::ResponseMode::Text);
                    }
                }
                agent.ptt_active.store(true, Ordering::Release);
                agent.sync_linger_ui_state(None);
                let _ = agent.play_earcon("ack_ok");
                agent.set_ui_status("listening", "Sol · PTT Listening...", "Håll Ctrl+Space och prata...");
            }
            if ptt_buf.len() < mic_sr as usize * 25 {
                ptt_buf.extend_from_slice(&chunk);
            }
            continue;
        } else if was_ptt {
            was_ptt = false;
            agent.ptt_active.store(false, Ordering::Release);
            agent.sync_linger_ui_state(None);
            // If Global Panic Stop or Handy Dictation aborted PTT mid-hold, discard buffer cleanly and keep Panic Stop latched!
            if ptt_aborted.swap(false, Ordering::AcqRel) {
                ptt_buf.clear();
                continue;
            }
            let mut spawned_turn = false;
            if ptt_buf.len() > (mic_sr as usize / 6) {
                let t_ptt = Instant::now();
                agent.set_ui_status("thinking", "Sol · PTT Tolkar...", "Förstår...");
                let _ = voice_bridge::write_pcm_wav(&ptt_wav, &ptt_buf, mic_sr);
                ptt_buf.clear();
                let active_lang = agent.router.active_language();
                let req = serde_json::json!({
                    "cmd": "transcribe",
                    "wav": ptt_wav.to_string_lossy(),
                    "lang": active_lang.iso_code(),
                    "denoise": true
                });
                match agent.call_warm_stt(&req) {
                    Ok(parsed) if parsed["ok"].as_bool() != Some(false) => {
                        // Re-check Panic Stop / Handy abort AFTER blocking ~250-500ms STT!
                        if ptt_aborted.swap(false, Ordering::AcqRel) {
                            continue;
                        }
                        let raw = parsed["text"].as_str().unwrap_or("").trim();
                        let clean_text = speech_gate::filter_whisper_hallucination(raw);
                        if !clean_text.is_empty() {
                            println!(
                                "[PTT Ctrl+Space] ({:.0} ms STT, lang={}) -> \"{clean_text}\"",
                                parsed["ms"].as_f64().unwrap_or(0.0),
                                active_lang.iso_code()
                            );
                            agent.meetings.append_utterance("Levi", &clean_text);
                            turn_busy.fetch_add(1, Ordering::AcqRel);
                            spawned_turn = true;
                            let turn_agent = agent.clone();
                            let last_reply_c = last_reply.clone();
                            let asd_c = asd.clone();
                            let busy_c = turn_busy.clone();
                            let clean_owned = clean_text.clone();
                            rt.spawn(async move {
                                struct DecrPttBusy(Arc<std::sync::atomic::AtomicUsize>);
                                impl Drop for DecrPttBusy {
                                    fn drop(&mut self) {
                                        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                                    }
                                }
                                let _busy_guard = DecrPttBusy(busy_c);
                                // NOTE: Do NOT clear `panic_stop_flag`/`GLOBAL_AUDIO_STOP` before `process_live_turn`!
                                // `process_live_turn` acquires `self.turn_lock` first (so preempted Turn 1 sees the stop flags and aborts cleanly),
                                // then clears both flags atomically once it owns `turn_lock`!
                                match turn_agent.process_live_turn(&clean_owned, true).await {
                                    Ok(out) => {
                                        if !out.reply_spoken.is_empty() {
                                            *last_reply_c.write() = out.reply_spoken.clone();
                                            asd_c.lock().mark_sol_replied();
                                        }
                                        println!(
                                            "[LATENCY] PTT | model={} | TOTAL={:.0}ms (0ms VAD wait!)",
                                            out.model_used,
                                            t_ptt.elapsed().as_secs_f64() * 1000.0
                                        );
                                    }
                                    Err(e) => {
                                        eprintln!("[PTT/TURN] ERROR: {e}");
                                        turn_agent.set_ui_status("idle", "Sol — Ready", &format!("Fel: {e}"));
                                    }
                                }
                            });
                        } else {
                            agent.set_ui_status("idle", "Sol — Ready", &last_reply.read());
                        }
                    }
                    Ok(parsed) => {
                        eprintln!("[PTT/ASR] ok=false: {}", parsed["error"].as_str().unwrap_or("unknown"));
                        agent.set_ui_status("idle", "Sol — Ready", &last_reply.read());
                    }
                    Err(e) => {
                        eprintln!("[PTT/ASR] failed: {e}");
                        agent.set_ui_status("idle", "Sol — Ready", &last_reply.read());
                    }
                }
            } else {
                ptt_buf.clear();
                agent.set_ui_status("idle", "Sol — Ready", &last_reply.read());
            }
            if !spawned_turn {
                // Only unlatch audio stop if neither Panic Stop fired mid-STT nor a preempted turn is still exiting!
                if !ptt_aborted.swap(false, Ordering::AcqRel) && turn_busy.load(Ordering::Acquire) == 0 {
                    audio_engine::clear_audio_stop();
                    agent.panic_stop_flag.store(false, Ordering::Release);
                }
            }
            continue;
        }

        // B0. Full-Duplex Simultaneous Talk + Listen streaming (Gemini Live / NVIDIA PersonaPlex):
        // Enforces Air-Gap Offline even mid-handshake (`is_active()`) and feeds LINEAR `raw_chunk` to WebRTC AEC3!
        if agent.duplex.is_active() {
            let disallowed = agent.duplex_disallowed_by_air_gap();
            if agent.router.active_response_mode() != sol_types::ResponseMode::Duplex || disallowed {
                agent.duplex.stop();
                if disallowed && agent.router.active_response_mode() == sol_types::ResponseMode::Duplex {
                    let _ = agent.router.set_response_mode(sol_types::ResponseMode::Text);
                }
                agent.sync_linger_ui_state(None);
            } else if agent.duplex.is_connected() {
                let cleaned = aec3.process_capture(&raw_chunk);
                if !cleaned.is_empty() {
                    let boosted = boost_for_asr(&cleaned);
                    agent.duplex.send_mic_f32(&boosted, mic_sr);
                }
                continue;
            }
        }

        // B. Full-Duplex Pure-Rust WebRTC AEC3 (`sonora`) running LIVE while SOL speaks (strictly LINEAR `raw_chunk`!):
        //    In PTT-only mode (`ptt_enabled=true`), skip ambient acoustic barge-in (user holds Ctrl+Space to interrupt!).
        if audio_engine::is_speaker_playing() && !agent.ptt_enabled.load(Ordering::Acquire) {
            let cleaned = aec3.process_capture(&raw_chunk);
            if !cleaned.is_empty() {
                // If barge-in already fired and audio is completing its 20 ms cosine fade-out, keep capturing cleanly!
                if is_capturing && audio_engine::is_audio_stop_requested() {
                    if utt_buf.len() < mic_sr as usize * 12 {
                        utt_buf.extend_from_slice(&cleaned);
                    }
                    continue;
                }
                let near_rms = (cleaned.iter().map(|x| x * x).sum::<f32>() / cleaned.len() as f32).sqrt();
                let chunk_ms = ((cleaned.len() as u64) * 1000) / mic_sr.max(1) as u64;
                let low_echo = aec3.residual_echo_likelihood() < 0.65;
                // Calibrated for Levi's quiet HD Audio mic (-43.6 dBFS / 0.0066 RMS) + 90 ms plosive hangover
                if near_rms > 0.010 && low_echo {
                    barge_in_ms_acc += chunk_ms;
                    barge_in_gap_ms = 0;
                    if barge_in_buf.len() < mic_sr as usize * 2 {
                        barge_in_buf.extend_from_slice(&cleaned);
                    }
                    let dec_live = speech_gate::evaluate_turn_4way(true, "", 0.80, 0.68, barge_in_ms_acc, 0.0);
                    let loud_interject = near_rms > 0.032 && barge_in_ms_acc >= 120;
                    if matches!(dec_live, sol_types::TurnJudgeDecision::BargeIn) || loud_interject {
                        println!(
                            "[voice-loop] Full-duplex AEC3 Barge-In (near_rms={near_rms:.3}, erle={:.1}dB, dur={}ms) -> 20 ms fade-out!",
                            aec3.estimated_erle_db(),
                            barge_in_ms_acc
                        );
                        agent.panic_stop_flag.store(true, Ordering::Release);
                        audio_engine::request_audio_stop();
                        let _ = agent.bridge.trigger_barge_in();
                        // Seed `utt_buf` & mark BOTH `is_capturing` and `vad` active so short barge-ins still
                        // fire `SpeechEnded` on silence AND continued speech suffers zero 80 ms onset drop!
                        utt_buf.clear();
                        utt_buf.extend_from_slice(&barge_in_buf);
                        vad.seed_speech_active(barge_in_ms_acc);
                        is_capturing = true;
                        smart_turn_extended = false;
                        smart_turn_deadline = None;
                        barge_in_ms_acc = 0;
                        barge_in_gap_ms = 0;
                        barge_in_buf.clear();
                        agent.set_ui_status("listening", "Sol — Avbruten, lyssnar...", &last_reply.read());
                    }
                } else if barge_in_ms_acc > 0 {
                    barge_in_gap_ms += chunk_ms;
                    if barge_in_gap_ms <= 90 {
                        // Bridge brief silent plosive closures ("t", "k", "p", word gaps)
                        if barge_in_buf.len() < mic_sr as usize * 2 {
                            barge_in_buf.extend_from_slice(&cleaned);
                        }
                    } else {
                        // Brief nod ended cleanly -> Backchannel preserved, Sol continues speaking smoothly!
                        barge_in_ms_acc = 0;
                        barge_in_gap_ms = 0;
                        barge_in_buf.clear();
                    }
                }
            }
            continue;
        } else if barge_in_ms_acc > 0 {
            barge_in_ms_acc = 0;
            barge_in_gap_ms = 0;
            barge_in_buf.clear();
        }

        // Skip starting a new hands-free capture while an async turn is still executing,
        // EXCEPT if barge-in already seeded `utt_buf` (keep capturing user's interrupting words while turn exits!).
        // Also keep refreshing `pre_roll` so speech starting right as a turn or inter-sentence pause ends keeps its onset.
        if turn_busy.load(Ordering::Acquire) > 0 {
            if is_capturing && utt_buf.len() < mic_sr as usize * 12 {
                utt_buf.extend_from_slice(&chunk);
            } else if !is_capturing {
                pre_roll.extend(chunk.iter().copied());
                while pre_roll.len() > pre_roll_cap_samples {
                    pre_roll.pop_front();
                }
            }
            continue;
        }

        // When Push-to-Talk mode is toggled ON in Sol UI, skip hands-free VAD auto-capture (listen ONLY on Ctrl+Space!)
        if agent.ptt_enabled.load(Ordering::Acquire) {
            is_capturing = false;
            utt_buf.clear();
            vad.reset();
            continue;
        }

        let mut dec = vad.process_frame(&chunk, false);
        // Smart-Turn extension deadline guard: if user went silent after an incomplete-turn pause, finalize after 1200 ms!
        if is_capturing
            && smart_turn_extended
            && matches!(dec, speech_gate::VadDecision::Silence)
            && smart_turn_deadline.is_some_and(|dl| Instant::now() >= dl)
        {
            dec = speech_gate::VadDecision::SpeechEnded;
        }

        match dec {
            speech_gate::VadDecision::SpeechActive | speech_gate::VadDecision::HesitationPause => {
                if !is_capturing {
                    is_capturing = true;
                    smart_turn_extended = false;
                    smart_turn_deadline = None;
                    utt_buf.clear();
                    // Prepend 120 ms pre-roll so initial speech onset is preserved cleanly for Whisper + CAM++
                    utt_buf.extend(pre_roll.drain(..));
                    agent.set_ui_status("listening", "Sol — Lyssnar...", &last_reply.read());
                } else if smart_turn_extended {
                    // User resumed speaking after Smart-Turn hesitation pause!
                    smart_turn_deadline = None;
                }
                if utt_buf.len() < mic_sr as usize * 12 {
                    utt_buf.extend_from_slice(&chunk);
                }
            }
            speech_gate::VadDecision::SpeechEnded => {
                if !is_capturing {
                    continue;
                }
                let dur_s = utt_buf.len() as f32 / mic_sr.max(1) as f32;
                let vad_wait_ms = if dur_s < 1.2 { vad_cmd_ms } else { vad_sent_ms };
                if dur_s < 0.30 {
                    is_capturing = false;
                    smart_turn_extended = false;
                    smart_turn_deadline = None;
                    utt_buf.clear();
                    agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                    continue;
                }
                let _ = voice_bridge::write_pcm_wav(&utt_wav, &utt_buf, mic_sr);
                // <5 ms CPU Paralinguistics (read-only until CAM++/VAD/ASD verify genuine owner speech!)
                let prosody_cue = speech_gate::analyze_user_prosody(&utt_buf, mic_sr);

                // Stage 1: Unified SINGLE-RPC Audio Intelligence (Silero VAD + CAM++ Voice ID + Smart-Turn v3
                // + adaptive SNR-gated DeepFilterNet3 + bilingual LID + faster-whisper in ONE call — saves ~350-600 ms!)
                let t_turn_start = Instant::now();
                let (eot_threshold, voice_lock_on, cam_th) = {
                    let sg = &agent.cfg.read().speech_gate;
                    (sg.eot_threshold, sg.biometric_voice_lock_enabled, sg.campplus_similarity_threshold)
                };
                agent.set_ui_status("thinking", "Sol — Tolkar...", &last_reply.read());
                let active_lang = agent.router.active_language();
                let pause_patience = if prosody_cue.pause_ratio > 0.30 { 0.72 } else { 0.62 };
                let proc_req = serde_json::json!({
                    "cmd": "process_utterance",
                    "wav": utt_wav.to_string_lossy(),
                    "lang": active_lang.iso_code(),
                    "denoise": true,
                    "eot_threshold": eot_threshold,
                    "pause_patience": pause_patience,
                    "check_turn": !smart_turn_extended && dur_s < 4.5,
                    "verify_speaker": voice_lock_on,
                    "sv_threshold": cam_th
                });
                let parsed = match agent.call_warm_stt(&proc_req) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!(
                            "[ASR] ERROR (stt_worker process_utterance failed, active_lang={}): {e}",
                            active_lang.iso_code()
                        );
                        is_capturing = false;
                        smart_turn_extended = false;
                        smart_turn_deadline = None;
                        utt_buf.clear();
                        agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                        continue;
                    }
                };
                if parsed["ok"].as_bool() == Some(false) {
                    eprintln!(
                        "[ASR] ERROR (stt_worker returned ok=false, active_lang={}): {}",
                        active_lang.iso_code(),
                        parsed["error"].as_str().unwrap_or("unknown")
                    );
                    is_capturing = false;
                    smart_turn_extended = false;
                    smart_turn_deadline = None;
                    utt_buf.clear();
                    agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                    continue;
                }
                let action = parsed["action"].as_str().unwrap_or("transcribed");
                match action {
                    "reject_speaker" => {
                        println!("[voice-loop] CAM++ Voice ID filtrerade bort okänd röst / TV-ljud.");
                        is_capturing = false;
                        smart_turn_extended = false;
                        smart_turn_deadline = None;
                        utt_buf.clear();
                        agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                        continue;
                    }
                    "reject_silence" => {
                        is_capturing = false;
                        smart_turn_extended = false;
                        smart_turn_deadline = None;
                        utt_buf.clear();
                        agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                        continue;
                    }
                    "extend_turn" => {
                        smart_turn_extended = true;
                        smart_turn_deadline = Some(Instant::now() + Duration::from_millis(900));
                        agent.set_ui_status("listening", "Sol — Väntar på fortsättning...", &last_reply.read());
                        continue;
                    }
                    _ => {}
                }
                let turn_st_prob = parsed["turn_prob"].as_f64().unwrap_or(1.0);
                let stt_ms = parsed["ms"].as_f64().unwrap_or(0.0);
                let raw_text = parsed["text"].as_str().unwrap_or("").trim();
                let clean_text = speech_gate::filter_whisper_hallucination(raw_text);
                if clean_text.len() < 2 || speech_gate::is_backchannel_utterance(&clean_text) {
                    is_capturing = false;
                    smart_turn_extended = false;
                    smart_turn_deadline = None;
                    utt_buf.clear();
                    agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                    continue;
                }
                agent.meetings.append_utterance("Levi", &clean_text);
                // Act on 4-way TurnJudge BEFORE clearing `utt_buf`: hold floor briefly (900 ms) only on true mid-thought hesitation!
                let turn_dec = speech_gate::evaluate_turn_4way(
                    false,
                    &clean_text,
                    turn_st_prob as f32,
                    eot_threshold,
                    (dur_s * 1000.0) as u64,
                    prosody_cue.pause_ratio,
                );
                if matches!(turn_dec, sol_types::TurnJudgeDecision::Hesitating)
                    && !smart_turn_extended
                    && dur_s < 6.0
                {
                    smart_turn_extended = true;
                    smart_turn_deadline = Some(Instant::now() + Duration::from_millis(900));
                    agent.set_ui_status("listening", "Sol — Väntar på fortsättning...", &last_reply.read());
                    continue;
                }
                is_capturing = false;
                smart_turn_extended = false;
                smart_turn_deadline = None;
                utt_buf.clear();

                println!(
                    "[ASR] ok | active_lang={} | decode_lang={} | detected={} ({:.2}) | model={} (b={}, {}) | total_stt={:.0}ms (vad={:.0} st={:.0} dfn={:.0}[snr={:.0}dB] lid={:.0} wh={:.0}) | turn={turn_dec:?} | tone={} | transcript=\"{clean_text}\"",
                    active_lang.iso_code(),
                    parsed["decode_lang"].as_str().unwrap_or(active_lang.iso_code()),
                    parsed["detected_lang"].as_str().unwrap_or("?"),
                    parsed["lang_prob"].as_f64().unwrap_or(0.0),
                    parsed["model"].as_str().unwrap_or(stt_model_arg),
                    parsed["beam_size"].as_u64().unwrap_or(0),
                    parsed["device"].as_str().unwrap_or(stt_dev_env),
                    stt_ms,
                    parsed["vad_ms"].as_f64().unwrap_or(0.0),
                    parsed["smart_turn_ms"].as_f64().unwrap_or(0.0),
                    parsed["dfn_ms"].as_f64().unwrap_or(0.0),
                    parsed["snr_db"].as_f64().unwrap_or(0.0),
                    parsed["lid_ms"].as_f64().unwrap_or(0.0),
                    parsed["whisper_ms"].as_f64().unwrap_or(0.0),
                    prosody_cue.tone.as_str(),
                );

                // Stage 2: Addressed Speech Gate
                let verdict = asd.lock().evaluate(&clean_text, &SpeakerIdentity::Owner, false, 0.90);
                if matches!(verdict, speech_gate::AsdVerdict::SilentDrop { .. }) {
                    println!("[voice-loop] ASD ignorerade bakgrundssnack: \"{clean_text}\"");
                    agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &last_reply.read());
                    continue;
                }

                // Only commit paralinguistic prosody & PAD stress/mood AFTER CAM++ Voice ID, Silero VAD,
                // hallucination/backchannel filter, TurnJudge, and ASD have ALL verified genuine owner speech!
                agent.router.set_user_prosody(prosody_cue);

                // Stage 3 & 4: Non-blocking async dispatch so mic thread keeps draining for live acoustic barge-in + Handy PTT!
                struct DecrTurnBusy(Arc<std::sync::atomic::AtomicUsize>);
                impl Drop for DecrTurnBusy {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                    }
                }
                turn_busy.fetch_add(1, Ordering::AcqRel);
                vad.reset();
                let turn_agent = agent.clone();
                let turn_busy_c = turn_busy.clone();
                let last_reply_c = last_reply.clone();
                let asd_c = asd.clone();
                rt.spawn(async move {
                    let _busy_guard = DecrTurnBusy(turn_busy_c);
                    match turn_agent.process_live_turn(&clean_text, true).await {
                        Ok(out) => {
                            if !out.reply_spoken.is_empty() {
                                *last_reply_c.write() = out.reply_spoken.clone();
                                // Open follow-up conversation window only when Sol actually replied (not on StopSpeaking / PanicStop)!
                                asd_c.lock().mark_sol_replied();
                            }
                            let total_ttfa = vad_wait_ms as f64 + t_turn_start.elapsed().as_secs_f64() * 1000.0;
                            let tool_names: Vec<&str> = out.tools_executed.iter().map(|t| t.tool.as_str()).collect();
                            println!(
                                "[LATENCY] model={} | lang={} | vad_silence={}ms | stt={:.0}ms | silent={} | earcon={:?} | llm_first_token={:.0}ms | llm_total={:.0}ms | tts_first_audio={:.0}ms | TOTAL_TURN={:.0}ms | tools={:?} | voice={}@{}x/{}steps",
                                out.model_used,
                                out.active_language,
                                vad_wait_ms,
                                stt_ms,
                                out.silent_action,
                                out.earcon_played,
                                out.llm_first_token_ms,
                                out.llm_total_ms,
                                out.tts_first_audio_ms,
                                total_ttfa,
                                tool_names,
                                out.voice_state.ref_name(),
                                out.voice_state.speed,
                                out.voice_state.num_steps
                            );
                        }
                        Err(e) => {
                            let err_lang = turn_agent.router.active_language();
                            eprintln!("[LLM/TURN] ERROR (active_lang={}): {e}", err_lang.iso_code());
                            let _ = turn_agent.play_earcon("error");
                            let notice = if let Some(ge) = e.downcast_ref::<cognitive_router::GeminiError>() {
                                ge.user_facing_message(err_lang)
                            } else if matches!(err_lang, Language::English) {
                                "Sorry, something went wrong handling that request. Please try again.".to_string()
                            } else {
                                "Något gick fel med svaret nyss. Prova igen.".to_string()
                            };
                            if !turn_agent.panic_stop_flag.load(Ordering::Acquire)
                                && !audio_engine::is_audio_stop_requested()
                            {
                                let _ = turn_agent.speak_error_notice(&notice, err_lang).await;
                            }
                            turn_agent.set_ui_status("idle", "Sol — Lyssnar lokalt", &notice);
                        }
                    }
                });
            }
            speech_gate::VadDecision::Silence => {
                if !is_capturing {
                    pre_roll.extend(chunk.iter().copied());
                    while pre_roll.len() > pre_roll_cap_samples {
                        pre_roll.pop_front();
                    }
                }
            }
        }
    }
    Ok(())
}

/// Live End-to-End Skydive Text + Direct Gemini Voice Latency Benchmark
async fn run_voice_latency_benchmark(
    root: &std::path::Path,
    cfg: SolConfig,
    persona_cfg: PersonaConfig,
    ram_total_gb: u64,
) -> Result<()> {
    let mem = Arc::new(SolMemoryStore::open(
        root.join(&cfg.memory.redb_path),
        cfg.memory.forgetting_curve_half_life_days,
    )?);
    let vault = DpapiVault::new(root);
    let key = vault
        .get_secret("GEMINI_API_KEY")
        .or_else(|| std::env::var("GEMINI_API_KEY").ok().filter(|s| !s.trim().is_empty()));
    let router = Arc::new(CognitiveRouter::new(root, cfg.clone(), persona_cfg, mem, key, ram_total_gb)?);

    let (sent_tx, _sent_rx) = std::sync::mpsc::channel::<String>();
    let metrics = router
        .stream_turn_sentences(
            "Say hi in one crisp warm sentence.",
            &SpeakerIdentity::Owner,
            Language::English,
            &sol_types::ActiveWindowContext::default(),
            sent_tx,
        )
        .await?;

    let tts_res = router
        .synthesize_gemini_voice_streaming(&metrics.full_text, None, &mut |_| true)
        .await?;
    let dur_s = tts_res.pcm.len() as f64 / voice_bridge::VOICE_SAMPLE_RATE as f64;
    println!("=== SOL-OS v4 SKYDIVE + DIRECT GEMINI VOICE BENCHMARK ===");
    println!("1. Gemini SSE TTFT (Text mode):  {:.1} ms (model={})", metrics.llm_first_token_ms, metrics.model_used);
    println!("2. Gemini SSE Total:             {:.1} ms", metrics.llm_total_ms);
    println!("3. Gemini Voice TTFA:            {:.1} ms (model={}, voice={}, {:.2}s PCM @ 24kHz, 0 MiB local VRAM)", tts_res.ttfa_ms, tts_res.model_used, tts_res.voice_used, dur_s);
    println!("Reply:                           \"{}\"", metrics.full_text);
    Ok(())
}
