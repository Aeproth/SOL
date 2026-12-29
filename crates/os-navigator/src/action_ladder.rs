use crate::{enumerate_monitors, enumerate_visible_windows, move_window_to_monitor, OpenSkyUiaClient, UiaScanReport};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppCheatSheet {
    pub app_name: String,
    pub learned_hotkeys: HashMap<String, String>,
    pub known_controls: Vec<String>,
}

/// Strict 3-Tier Action Ladder (#641, #676-#679):
/// Tier 1 (Sub-ms): Local API / Win32 Direct / Hotkey Cache
/// Tier 2 (Few ms): OpenSky-UIA Dedicated STA Thread
/// Tier 3 (Visual): DXGI Frame + Set-of-Mark Fallback
pub struct ActionLadder {
    pub uia: OpenSkyUiaClient,
    cheat_sheets: HashMap<String, AppCheatSheet>,
}

impl ActionLadder {
    pub fn new(uia_timeout_ms: u64) -> Self {
        Self {
            uia: OpenSkyUiaClient::spawn(uia_timeout_ms),
            cheat_sheets: HashMap::new(),
        }
    }

    /// Tier 1: Move VLC (or matching window) directly to TV / secondary display in <5 ms
    pub fn move_app_to_secondary_or_tv(&self, title_hint: &str) -> Result<String> {
        let monitors = enumerate_monitors();
        let target_mon = monitors
            .iter()
            .find(|m| !m.is_primary)
            .or_else(|| monitors.first())
            .context("No monitors found")?;
        let wins = enumerate_visible_windows();
        let low = title_hint.to_lowercase();
        if let Some(w) = wins.iter().find(|w| w.title.to_lowercase().contains(&low)) {
            move_window_to_monitor(w.hwnd, target_mon)?;
            Ok(format!(
                "Moved '{}' to {} ({}x{} at {},{})",
                w.title, target_mon.device_name, target_mon.width, target_mon.height, target_mon.x, target_mon.y
            ))
        } else {
            Ok(format!(
                "Window '{title_hint}' not currently open; secondary display ready at {} ({}x{})",
                target_mon.device_name, target_mon.width, target_mon.height
            ))
        }
    }

    /// Tier 2 -> Tier 3 Fallback: Scan foreground UIA or seamlessly fall back to DXGI Set-of-Mark on 150ms hang
    pub fn inspect_active_ui(&mut self, max_depth: usize) -> Result<UiaScanReport> {
        let rep = self.uia.scan_foreground(max_depth, 60)?;
        if !rep.fell_back_to_visual && !rep.controls.is_empty() {
            // Self-Learning App-Adapter (#677): cache learned controls locally
            let entry = self
                .cheat_sheets
                .entry(rep.window_title.clone())
                .or_insert_with(|| AppCheatSheet {
                    app_name: rep.window_title.clone(),
                    learned_hotkeys: HashMap::new(),
                    known_controls: Vec::new(),
                });
            entry.known_controls = rep.controls.iter().take(20).map(|c| c.name.clone()).collect();
        }
        Ok(rep)
    }

    pub fn save_cheat_sheets(&self, path: impl AsRef<Path>) -> Result<()> {
        if let Some(parent) = path.as_ref().parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(&self.cheat_sheets)?)?;
        Ok(())
    }
}
