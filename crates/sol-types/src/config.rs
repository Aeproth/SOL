use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolConfig {
    pub general: GeneralConfig,
    pub hardware: HardwareConfig,
    pub router: RouterConfig,
    pub audio: AudioConfig,
    pub speech_gate: SpeechGateConfig,
    pub voice: VoiceConfig,
    pub memory: MemoryConfig,
    pub navigator: NavigatorConfig,
    pub proactivity: ProactivityConfig,
    pub integrations: IntegrationsConfig,
    pub ui: UiConfig,
    #[serde(default)]
    pub feedback: FeedbackConfig,
    #[serde(default)]
    pub dictation: DictationConfig,
    #[serde(default)]
    pub linger: LingerConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneralConfig {
    pub assistant_name: String,
    pub primary_language: String,
    pub secondary_language: String,
    pub auto_code_switch: bool,
    pub air_gap_offline: bool,
    pub incognito_default: bool,
    pub log_spoken_words: bool,
    pub hot_reload_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareConfig {
    pub active_hardware_profile: String,
    pub vram_total_mib: u64,
    pub vram_budget_hybrid_mib: u64,
    pub vram_budget_local_mib: u64,
    pub vram_game_mode_max_mib: u64,
    pub ram_budget_core_mib: u64,
    pub gpu_idle_timeout_secs: u64,
    pub gpu_thermal_throttle_c: u32,
    pub pin_audio_thread_core: usize,
    pub set_high_perf_power_plan: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterConfig {
    pub prefer_local_when_no_api_key: bool,
    #[serde(default)]
    pub prefer_cloud_brain: bool,
    pub daily_cloud_budget_usd: f64,
    pub daily_cloud_max_tokens: u64,
    pub cloud_health_probe_secs: u64,
    pub semantic_cache_similarity: f32,
    pub semantic_cache_ttl_secs: u64,
    pub max_voice_fast_tokens: u32,
    pub progressive_disclosure: bool,
    pub freshness_default_days: u32,
    pub anti_sycophancy_enabled: bool,
    pub critic_builder_enabled: bool,
    pub pre_mortem_enabled: bool,
    pub gemini: GeminiConfig,
    pub ollama: OllamaConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeminiConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub fast_model: String,
    pub balanced_model: String,
    pub deep_model: String,
    pub thinking_off_in_fast_mode: bool,
    pub context_caching: bool,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OllamaConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub active_local_profile: String,
    pub keep_alive: String,
    pub timeout_ms: u64,
    pub profiles: HashMap<String, OllamaHardwareProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OllamaHardwareProfile {
    pub chat_model: String,
    pub fast_model: String,
    pub vision_model: String,
    pub deep_model: String,
    pub num_ctx: u32,
    pub num_gpu: i32,
    pub kv_cache_quant: String,
    pub thinking_fast: bool,
    pub thinking_deep: bool,
    pub min_system_ram_gb: u64,
    #[serde(default)]
    pub auto_promote_when_ram_detected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioConfig {
    pub input_sample_rate: u32,
    pub vad_sample_rate: u32,
    pub output_sample_rate: u32,
    pub buffer_ms: u32,
    pub aec3_enabled: bool,
    pub deep_filter_enabled: bool,
    pub ducking_target_gain: f32,
    pub ducking_fade_ms: u32,
    pub barge_in_fade_ms: u32,
    pub master_eq_deesser: bool,
    pub master_room_reverb_mix: f32,
    pub organic_micro_sounds: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeechGateConfig {
    pub always_on_hands_free: bool,
    #[serde(default)]
    pub ptt_enabled: bool,
    #[serde(default = "default_mic_gain_db")]
    pub mic_gain_db: f32,
    pub push_to_talk_hotkey: String,
    pub push_to_mute_hotkey: String,
    pub panic_kill_hotkey: String,
    pub command_palette_hotkey: String,
    pub circle_to_search_hotkey: String,
    pub vad_silence_cmd_ms: u64,
    pub vad_silence_sentence_ms: u64,
    pub vad_hesitation_ms: u64,
    #[serde(default = "default_vad_onset_ms")]
    pub vad_onset_ms: u64,
    #[serde(default = "default_eot_threshold")]
    pub eot_threshold: f32,
    #[serde(default = "default_campplus_threshold")]
    pub campplus_similarity_threshold: f32,
    pub follow_up_window_secs: u64,
    pub biometric_voice_lock_enabled: bool,
    pub biometric_similarity_threshold: f32,
    pub asd_min_confidence: f32,
    pub wake_words: Vec<String>,
    pub discord_call_require_wake_word: bool,
}

fn default_mic_gain_db() -> f32 { 6.0 }
fn default_vad_onset_ms() -> u64 { 80 }
fn default_eot_threshold() -> f32 { 0.68 }
fn default_campplus_threshold() -> f32 { 0.56 }
fn default_voice_steps() -> u8 { 12 }
fn default_cloud_voice_steps() -> u8 { 12 }
fn default_voice_guidance() -> f32 { 2.0 }
fn default_voice_speed() -> f32 { 1.00 }
fn default_voice_pause_ms() -> u16 { 180 }
fn default_voice_ref() -> String { "Sulafat".into() }
fn default_tts_engine() -> String { "gemini_tts".into() }
fn default_response_mode() -> String { "text".into() }
fn default_gemini_tts_model() -> String { "gemini-3.8-flash-lite-tts".into() }
fn default_gemini_tts_fallback_model() -> String { "gemini-3.8-flash-tts".into() }
fn default_gemini_voice_name() -> String { "Sulafat".into() }
fn default_gemini_voice_style() -> String { "warm, calm, natural conversational partner".into() }
fn default_crossfade_ms() -> u16 { 24 }
fn default_edge_silence_ms() -> u16 { 40 }
fn default_target_lufs() -> f32 { -17.0 }
fn default_true_peak_ceiling_db() -> f32 { -1.0 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceConfig {
    #[serde(default)]
    pub source_desktop_wav: String,
    #[serde(default)]
    pub ref_dir: String,
    #[serde(default = "default_tts_engine")]
    pub transport: String,
    #[serde(default = "default_tts_engine")]
    pub primary_engine: String,
    #[serde(default = "default_tts_engine")]
    pub active_tts_engine: String,
    #[serde(default = "default_response_mode")]
    pub response_mode: String,
    #[serde(default = "default_gemini_tts_model")]
    pub gemini_tts_model: String,
    #[serde(default = "default_gemini_tts_fallback_model")]
    pub gemini_tts_fallback_model: String,
    #[serde(default = "default_gemini_voice_name")]
    pub gemini_voice_name: String,
    #[serde(default = "default_gemini_voice_style")]
    pub gemini_voice_style: String,
    #[serde(default)]
    pub fallback_sv_engine: String,
    #[serde(default)]
    pub fallback_en_engine: String,
    #[serde(default = "default_first_chunk_words")]
    pub first_chunk_words: usize,
    #[serde(default = "default_trim_db")]
    pub trim_leading_silence_db: f32,
    #[serde(default)]
    pub pre_synthesized_fillers: bool,
    #[serde(default = "default_voice_steps")]
    pub num_steps: u8,
    #[serde(default = "default_cloud_voice_steps")]
    pub cloud_num_steps: u8,
    #[serde(default = "default_voice_guidance")]
    pub guidance_scale: f32,
    #[serde(default = "default_voice_speed")]
    pub speed: f32,
    #[serde(default = "default_voice_pause_ms")]
    pub pause_ms: u16,
    #[serde(default = "default_crossfade_ms")]
    pub crossfade_ms: u16,
    #[serde(default = "default_edge_silence_ms")]
    pub edge_silence_ms: u16,
    #[serde(default = "default_target_lufs")]
    pub target_lufs: f32,
    #[serde(default = "default_true_peak_ceiling_db")]
    pub true_peak_ceiling_db: f32,
    #[serde(default = "default_voice_ref")]
    pub active_ref: String,
    #[serde(default)]
    pub personaplex: PersonaPlexConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonaPlexConfig {
    #[serde(default)]
    pub enabled: bool,
    /// `"gemini_live"` (default: zero local VRAM, works on 8 GB RTX 3060 Ti) or `"personaplex"` (remote/WSL2 Moshi WS server).
    #[serde(default = "default_duplex_backend")]
    pub duplex_backend: String,
    #[serde(default = "default_personaplex_endpoint")]
    pub endpoint: String,
    #[serde(default = "default_personaplex_voice")]
    pub voice_prompt: String,
    #[serde(default = "default_gemini_live_model")]
    pub gemini_live_model: String,
    #[serde(default = "default_gemini_duplex_model")]
    pub gemini_duplex_model: String,
    #[serde(default = "default_live_voice")]
    pub gemini_live_voice: String,
}

fn default_duplex_backend() -> String { "gemini_live".into() }
fn default_personaplex_endpoint() -> String { "wss://127.0.0.1:8998/api/chat".into() }
fn default_personaplex_voice() -> String { "NATF2.pt".into() }
fn default_gemini_live_model() -> String { "gemini-live-1".into() }
fn default_gemini_duplex_model() -> String { "gemini-live-duplex-1".into() }
fn default_live_voice() -> String { "Fola".into() }

impl Default for PersonaPlexConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            duplex_backend: default_duplex_backend(),
            endpoint: default_personaplex_endpoint(),
            voice_prompt: default_personaplex_voice(),
            gemini_live_model: default_gemini_live_model(),
            gemini_duplex_model: default_gemini_duplex_model(),
            gemini_live_voice: default_live_voice(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LingerConfig {
    #[serde(default = "default_wiki_dir")]
    pub wiki_dir: String,
    #[serde(default = "default_agent_memory_dir")]
    pub agent_memory_dir: String,
    #[serde(default = "default_proactive_dir")]
    pub proactive_dir: String,
    #[serde(default = "default_playground_dir")]
    pub playground_dir: String,
    #[serde(default = "default_meetings_dir")]
    pub meetings_dir: String,
    #[serde(default = "default_skills_dir")]
    pub skills_dir: String,
    #[serde(default = "default_quiet_start")]
    pub quiet_hours_start: u32,
    #[serde(default = "default_quiet_end")]
    pub quiet_hours_end: u32,
    #[serde(default = "default_true")]
    pub dreaming_enabled: bool,
    #[serde(default)]
    pub polystrata_endpoint: String,
    #[serde(default = "default_max_concurrent_tasks")]
    pub max_concurrent_tasks: usize,
}

fn default_wiki_dir() -> String { "data/wiki".into() }
fn default_agent_memory_dir() -> String { "data/agent-memory".into() }
fn default_proactive_dir() -> String { "data/proactive".into() }
fn default_playground_dir() -> String { "data/playground".into() }
fn default_meetings_dir() -> String { "data/meetings".into() }
fn default_skills_dir() -> String { "config/skills".into() }
fn default_quiet_start() -> u32 { 22 }
fn default_quiet_end() -> u32 { 8 }
fn default_max_concurrent_tasks() -> usize { 4 }

impl Default for LingerConfig {
    fn default() -> Self {
        Self {
            wiki_dir: default_wiki_dir(),
            agent_memory_dir: default_agent_memory_dir(),
            proactive_dir: default_proactive_dir(),
            playground_dir: default_playground_dir(),
            meetings_dir: default_meetings_dir(),
            skills_dir: default_skills_dir(),
            quiet_hours_start: default_quiet_start(),
            quiet_hours_end: default_quiet_end(),
            dreaming_enabled: true,
            polystrata_endpoint: String::new(),
            max_concurrent_tasks: default_max_concurrent_tasks(),
        }
    }
}

fn default_first_chunk_words() -> usize { 7 }
fn default_trim_db() -> f32 { -42.0 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedbackConfig {
    #[serde(default = "default_true")]
    pub silent_simple_actions: bool,
    #[serde(default = "default_earcon_dir")]
    pub earcon_dir: String,
    #[serde(default)]
    pub max_simple_ack_words: usize,
}

fn default_true() -> bool { true }
fn default_earcon_dir() -> String { "assets/sounds".into() }

impl Default for FeedbackConfig {
    fn default() -> Self {
        Self {
            silent_simple_actions: true,
            earcon_dir: default_earcon_dir(),
            max_simple_ack_words: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictationConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_dict_hotkey")]
    pub hotkey: String,
    #[serde(default = "default_dict_mode")]
    pub mode: String,
    #[serde(default = "default_true")]
    pub restore_clipboard: bool,
}

fn default_dict_hotkey() -> String { "Ctrl+Alt+Space".into() }
fn default_dict_mode() -> String { "hold".into() }

impl Default for DictationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: default_dict_hotkey(),
            mode: default_dict_mode(),
            restore_clipboard: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryConfig {
    pub redb_path: String,
    pub vector_index_path: String,
    pub snapshot_dir: String,
    pub snapshot_keep_days: usize,
    pub nightly_dream_hour: u32,
    pub forgetting_curve_half_life_days: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigatorConfig {
    pub uia_timeout_ms: u64,
    pub uia_max_depth: usize,
    pub mouse_interrupt_enabled: bool,
    pub instant_warp_ms: u64,
    pub click_ripple_enabled: bool,
    pub undo_stack_depth: usize,
    pub default_tv_audio_hint: String,
    pub default_headset_audio_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProactivityConfig {
    pub enabled: bool,
    pub max_unsolicited_per_day: u32,
    pub quiet_hours_start: String,
    pub quiet_hours_end: String,
    pub respect_fullscreen_games: bool,
    pub respect_guests: bool,
    pub ignore_demote_threshold: u32,
    pub smhi_lat: f64,
    pub smhi_lon: f64,
    pub smhi_poll_mins: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationsConfig {
    pub wiz_enabled: bool,
    pub wiz_udp_port: u16,
    pub wiz_breathing_secs: f32,
    pub gmail_enabled: bool,
    pub gmail_never_auto_send: bool,
    pub discord_enabled: bool,
    pub chrome_cdp_port: u16,
    pub searxng_url: String,
    pub pwa_bind: String,
    pub pwa_require_pin_qr: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiConfig {
    pub style: String,
    pub target_fps: u32,
    pub frosted_glass: bool,
    pub stealth_exclude_from_capture: bool,
    pub dynamic_island_dock: String,
    pub circadian_warmth: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersonalitySliders {
    pub behaglig: u8,
    pub bestamd: u8,
    pub flortig: u8,
    pub sexig: u8,
    pub rolig: u8,
}

impl PersonalitySliders {
    pub fn clamp_all(&mut self) {
        self.behaglig = self.behaglig.min(100);
        self.bestamd = self.bestamd.min(100);
        self.flortig = self.flortig.min(100);
        self.sexig = self.sexig.min(100);
        self.rolig = self.rolig.min(100);
    }

    /// Lagom Guardrail (#624): prevents tonal collision or caricature exaggeration
    pub fn apply_lagom_guardrail(&mut self, max_combined: u16, user_stressed: bool) {
        self.clamp_all();
        if user_stressed {
            self.rolig = self.rolig.min(15);
            self.flortig = 0;
            self.sexig = 0;
            self.behaglig = self.behaglig.max(75);
        }
        let combined = self.rolig as u16 + self.bestamd as u16;
        if combined > max_combined {
            let excess = (combined - max_combined) as u8;
            self.rolig = self.rolig.saturating_sub(excess);
        }
    }

    /// Context-Aware Auto-Mixing (#623)
    pub fn apply_context_override(&self, is_work_study: bool, is_guest: bool) -> Self {
        let mut out = *self;
        if is_guest {
            out.flortig = 0;
            out.sexig = 0;
            out.behaglig = out.behaglig.max(75);
            out.bestamd = out.bestamd.min(50);
        } else if is_work_study {
            out.flortig = 0;
            out.sexig = 0;
            out.bestamd = out.bestamd.max(75);
            out.rolig = out.rolig.min(25);
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LagomGuardrail {
    pub max_combined_playful_strict: u16,
    pub suppress_humor_on_user_stress: bool,
    pub max_spoken_sentences_casual: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProsodyMapping {
    pub base_speed: f32,
    pub min_speed: f32,
    pub max_speed: f32,
    pub late_night_speed_delta: f32,
    pub late_night_volume_gain: f32,
    pub pitch_jitter_pct: f32,
    pub comma_pause_ms: u32,
    pub sentence_pause_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonaConfig {
    pub sliders: PersonalitySliders,
    pub lagom_guardrail: LagomGuardrail,
    pub presets: HashMap<String, PersonalitySliders>,
    pub prosody_mapping: ProsodyMapping,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserRule {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default = "default_true")]
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserRulesFile {
    #[serde(default)]
    pub rules: Vec<UserRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WizBulbConfig {
    pub name: String,
    #[serde(default)]
    pub alias: Vec<String>,
    pub ip: String,
    pub mac: String,
    pub module: String,
    pub firmware: String,
    #[serde(default)]
    pub signal_bulb: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WizSceneConfig {
    pub temp: Option<u16>,
    pub dimming: Option<u8>,
    pub r: Option<u8>,
    pub g: Option<u8>,
    pub b: Option<u8>,
    pub scene_id: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WizSignalsConfig {
    pub leave_amber: [u8; 3],
    pub vip_cyan: [u8; 3],
    pub urgent_coral: [u8; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WizDevicesFile {
    #[serde(default)]
    pub bulbs: Vec<WizBulbConfig>,
    #[serde(default)]
    pub scenes: HashMap<String, WizSceneConfig>,
    pub signals: WizSignalsConfig,
}

impl SolConfig {
    pub fn load_from(path: impl AsRef<Path>) -> Result<Self> {
        let p = path.as_ref();
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("Failed to read config: {}", p.display()))?;
        toml::from_str(text.trim_start_matches('\u{feff}'))
            .with_context(|| format!("Failed to parse TOML: {}", p.display()))
    }

    pub fn resolve_ollama_profile(&self, detected_ram_gb: u64) -> (&str, &OllamaHardwareProfile) {
        let requested = self.router.ollama.active_local_profile.as_str();
        // Auto-promote to Qwen4-35B-A3B if user upgraded to 32 GB RAM and opted into auto_promote
        if let Some(q4) = self.router.ollama.profiles.get("qwen4_35b_a3b_32gb") {
            if requested == "qwen4_35b_a3b_32gb" && detected_ram_gb >= q4.min_system_ram_gb {
                return ("qwen4_35b_a3b_32gb", q4);
            }
            if q4.auto_promote_when_ram_detected && detected_ram_gb >= q4.min_system_ram_gb {
                return ("qwen4_35b_a3b_32gb", q4);
            }
        }
        if let Some(prof) = self.router.ollama.profiles.get(requested) {
            if detected_ram_gb >= prof.min_system_ram_gb || requested == "rtx3060ti_8gb" {
                return (requested, prof);
            }
        }
        if let Some(default_prof) = self.router.ollama.profiles.get("rtx3060ti_8gb") {
            return ("rtx3060ti_8gb", default_prof);
        }
        let (k, v) = self.router.ollama.profiles.iter().next().expect("At least one Ollama profile must exist");
        (k.as_str(), v)
    }
}

impl PersonaConfig {
    pub fn load_from(path: impl AsRef<Path>) -> Result<Self> {
        let p = path.as_ref();
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("Failed to read persona_config: {}", p.display()))?;
        toml::from_str(text.trim_start_matches('\u{feff}'))
            .with_context(|| format!("Failed to parse persona_config: {}", p.display()))
    }

    pub fn save_to(&self, path: impl AsRef<Path>) -> Result<()> {
        let text = toml::to_string_pretty(self)?;
        let p = path.as_ref();
        let tmp = p.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, p)?;
        Ok(())
    }
}

pub fn workspace_root() -> PathBuf {
    if let Ok(env_root) = std::env::var("SOL_ROOT") {
        return PathBuf::from(env_root);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("config").join("sol.toml").exists() {
        return cwd;
    }
    PathBuf::from(r"c:\Users\levi\Desktop\SOL")
}
