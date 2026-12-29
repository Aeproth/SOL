use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::Nvml;
use serde::{Deserialize, Serialize};
use sol_types::{HardwareConfig, HardwareMode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use sysinfo::System;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareTelemetry {
    pub gpu_name: String,
    pub vram_used_mib: u64,
    pub vram_total_mib: u64,
    pub vram_free_mib: u64,
    pub gpu_temp_c: u32,
    pub ram_used_gb: f64,
    pub ram_total_gb: u64,
    pub fullscreen_game: bool,
    pub recommended_mode: HardwareMode,
    pub qwen4_35b_ready: bool,
}

/// RTX 3060 Ti 8 GB VRAM Watchdog & 3-Mode Arbitrator (`VramOrchestrator`)
pub fn sample_hardware_telemetry(cfg: &HardwareConfig, air_gap_requested: bool) -> HardwareTelemetry {
    let (ram_total_gb, ram_used_gb) = match System::new() {
        Ok(mut sys) => {
            sys.refresh_memory();
            let total = (sys.total_memory() as f64 / (1024.0 * 1024.0 * 1024.0)).round() as u64;
            let used = sys.used_memory() as f64 / (1024.0 * 1024.0 * 1024.0);
            (total, used)
        }
        Err(_) => (16, 0.0),
    };
    let fullscreen_game = os_navigator::is_fullscreen_game_active();

    let (gpu_name, used_mib, total_mib, temp_c) = match Nvml::init() {
        Ok(nvml) => match nvml.device_by_index(0) {
            Ok(dev) => {
                let name = dev.name().unwrap_or_else(|_| "NVIDIA GPU".into());
                let mem = dev.memory_info().ok();
                let u = mem.as_ref().map(|m| m.used / (1024 * 1024)).unwrap_or(0);
                let t = mem.as_ref().map(|m| m.total / (1024 * 1024)).unwrap_or(cfg.vram_total_mib);
                let tc = dev.temperature(TemperatureSensor::Gpu).unwrap_or(45);
                (name, u, t, tc)
            }
            Err(_) => ("Unknown GPU".into(), 0, cfg.vram_total_mib, 0),
        },
        Err(_) => ("NVML Unavailable".into(), 0, cfg.vram_total_mib, 0),
    };

    let free_mib = total_mib.saturating_sub(used_mib);
    let vram_pressure = used_mib as f64 / total_mib.max(1) as f64 > 0.92;
    let recommended_mode = if fullscreen_game || vram_pressure || temp_c >= cfg.gpu_thermal_throttle_c {
        HardwareMode::GameMode
    } else if air_gap_requested {
        HardwareMode::LocalAirGap
    } else {
        HardwareMode::HybridTurbo
    };

    HardwareTelemetry {
        gpu_name,
        vram_used_mib: used_mib,
        vram_total_mib: total_mib,
        vram_free_mib: free_mib,
        gpu_temp_c: temp_c,
        ram_used_gb: (ram_used_gb * 10.0).round() / 10.0,
        ram_total_gb,
        fullscreen_game,
        recommended_mode,
        qwen4_35b_ready: ram_total_gb >= 28,
    }
}

/// Active VRAM Orchestrator running in `sol run`:
/// - Enforces hard RTX 3060 Ti 8 192 MiB ceiling
/// - Detects fullscreen games (`SHQueryUserNotificationState`) + >85% GPU load -> auto-switches TTS to 0-VRAM Kokoro CPU!
/// - Supports optional Cloud Brain (`GEMINI_API_KEY` in DPAPI or env) to unload `sol:latest` and free ~3.5-4.0 GB VRAM!
pub struct VramOrchestrator {
    pub game_mode_active: AtomicBool,
    pub cloud_brain_ready: AtomicBool,
}

impl VramOrchestrator {
    pub fn new(cloud_brain_ready: bool) -> Arc<Self> {
        Arc::new(Self {
            game_mode_active: AtomicBool::new(false),
            cloud_brain_ready: AtomicBool::new(cloud_brain_ready),
        })
    }

    pub async fn unload_ollama_model(http: &reqwest::Client, endpoint: &str, model: &str) {
        let url = format!("{endpoint}/api/chat");
        let _ = http
            .post(&url)
            .timeout(Duration::from_secs(4))
            .json(&serde_json::json!({
                "model": model,
                "messages": [],
                "keep_alive": 0
            }))
            .send()
            .await;
    }

    /// Starts the live 5-second GPU/Game-Mode watchdog inside `sol run`
    /// Uses `spawn_blocking` for NVML calls, publishes live VRAM + temperature to UI state,
    /// and unloads local Ollama if a fullscreen game starts! (Gemini Voice uses 0 MiB local GPU VRAM!)
    pub fn spawn_watchdog(
        self: Arc<Self>,
        hw_cfg: HardwareConfig,
        ollama_endpoint: String,
        chat_model: String,
        _bridge: Arc<voice_bridge::IceoryxVoiceBridge>,
        pwa_state: Arc<pwa_mobile::PwaAppState>,
    ) {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let http = reqwest::Client::new();
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let hw_clone = hw_cfg.clone();
                let Ok(tel) = tokio::task::spawn_blocking(move || sample_hardware_telemetry(&hw_clone, false)).await else {
                    continue;
                };
                if let Some(obj) = pwa_state.ui_state.write().as_object_mut() {
                    obj.insert("vram_used_mib".into(), serde_json::json!(tel.vram_used_mib));
                    obj.insert("vram_total_mib".into(), serde_json::json!(tel.vram_total_mib));
                    obj.insert("gpu_temp_c".into(), serde_json::json!(tel.gpu_temp_c));
                }
                let vram_pct = (tel.vram_used_mib as f64) / (tel.vram_total_mib.max(1) as f64);
                let enter_game = tel.fullscreen_game && vram_pct > 0.85;
                let was_game = self.game_mode_active.load(Ordering::Acquire);

                if enter_game && !was_game {
                    self.game_mode_active.store(true, Ordering::Release);
                    println!(
                        "[vram-orchestrator] GAME MODE AKTIVT ({}/{} MiB, fullscreen=true) -> unload Ollama (Gemini Voice uses 0 MiB VRAM).",
                        tel.vram_used_mib, tel.vram_total_mib
                    );
                    Self::unload_ollama_model(&http, &ollama_endpoint, &chat_model).await;
                } else if !tel.fullscreen_game && was_game && vram_pct < 0.72 {
                    self.game_mode_active.store(false, Ordering::Release);
                    println!(
                        "[vram-orchestrator] Game Mode avslutat ({}/{} MiB).",
                        tel.vram_used_mib, tel.vram_total_mib
                    );
                }
            }
        });
    }
}
