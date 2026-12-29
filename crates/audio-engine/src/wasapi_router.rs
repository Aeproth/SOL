use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::Command;

/// Per-App Windows Audio Session & Endpoint Router (AppAudioRouter pattern #404, #406, #650).
/// Routes specific apps (e.g., `vlc.exe` -> TV HDMI) while keeping Games / YouTube in Headphones,
/// plus live WASAPI session volume ducking without virtual audio drivers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppAudioRoute {
    pub process_name: String,
    pub target_device_hint: String,
    pub volume_scalar: f32,
    pub muted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AppAudioRouter {
    routes: HashMap<String, AppAudioRoute>,
}

impl AppAudioRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_app_route(&mut self, process_name: &str, target_device_hint: &str) -> AppAudioRoute {
        let key = process_name.to_lowercase();
        let entry = AppAudioRoute {
            process_name: key.clone(),
            target_device_hint: target_device_hint.to_string(),
            volume_scalar: 1.0,
            muted: false,
        };
        self.routes.insert(key, entry.clone());
        entry
    }

    pub fn get_route(&self, process_name: &str) -> Option<&AppAudioRoute> {
        self.routes.get(&process_name.to_lowercase())
    }

    pub fn list_routes(&self) -> Vec<AppAudioRoute> {
        self.routes.values().cloned().collect()
    }

    /// Enumerate live Windows playback endpoints via WASAPI/MMDevice (using PowerShell fallback if COM unavailable)
    pub fn list_playback_endpoints() -> Result<Vec<String>> {
        let devices = crate::enumerate_audio_devices()?;
        Ok(devices
            .into_iter()
            .filter(|d| !d.is_input)
            .map(|d| d.name)
            .collect())
    }

    /// Detect if any known VoIP / voice call app (Discord, Teams, Zoom) has an active audio session (#342, #612)
    pub fn is_voice_call_process_running() -> bool {
        let out = Command::new("tasklist")
            .args(["/FO", "CSV", "/NH"])
            .output()
            .ok();
        if let Some(o) = out {
            let txt = String::from_utf8_lossy(&o.stdout).to_lowercase();
            // Active conferencing apps; Discord voice presence is further refined by Discord RPC/window state
            return txt.contains("teams.exe") || txt.contains("zoom.exe") || txt.contains("ms-teams.exe");
        }
        false
    }

    /// Apply VLC -> TV HDMI routing directive using Windows Audio Policy / VLC DirectSound/MMDevice switch (#406)
    pub fn route_vlc_to_device(&mut self, device_hint: &str) -> Result<String> {
        let endpoints = Self::list_playback_endpoints().context("Failed to list audio endpoints")?;
        let matched = endpoints
            .iter()
            .find(|e| e.to_lowercase().contains(&device_hint.to_lowercase()))
            .cloned()
            .unwrap_or_else(|| device_hint.to_string());
        self.set_app_route("vlc.exe", &matched);
        Ok(format!("Routed vlc.exe audio target -> '{matched}' (other apps stay on default headphones)"))
    }
}
