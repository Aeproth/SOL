use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sol_types::WizDevicesFile;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WizBulbState {
    pub ip: String,
    pub raw_pilot: Value,
    pub rtt_ms: f64,
}

#[derive(Debug, Clone, Copy)]
pub enum BreathingSignal {
    LeaveAmber,   // Warm amber: time to prepare to leave (transit + weather, #593)
    VipCyan,      // Calm cyan: VIP Discord/Gmail message (#593)
    UrgentCoral,  // Soft red-coral: strictly urgent call/emergency (#593)
}

/// Local WiZ UDP Direct Controller (<50 ms, 0 cloud, 0 tokens, #323, #593, #601, #608)
pub struct WizController {
    pub devices: WizDevicesFile,
    port: u16,
}

impl WizController {
    pub fn load_from(path: impl AsRef<Path>, port: u16) -> Result<Self> {
        let text = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("Failed to read {}", path.as_ref().display()))?;
        let devices: WizDevicesFile = toml::from_str(&text)?;
        Ok(Self { devices, port })
    }

    pub async fn send_udp_command(&self, ip: &str, payload: &Value) -> Result<(Value, f64)> {
        let t0 = Instant::now();
        let sock = UdpSocket::bind("0.0.0.0:0").await?;
        let target: SocketAddr = format!("{ip}:{}", self.port).parse()?;
        let data = serde_json::to_vec(payload)?;
        sock.send_to(&data, target).await?;

        let mut buf = [0u8; 4096];
        let (n, _) = tokio::time::timeout(Duration::from_millis(1200), sock.recv_from(&mut buf))
            .await
            .with_context(|| format!("WiZ UDP timeout waiting for {ip}"))??;
        let resp: Value = serde_json::from_slice(&buf[..n])?;
        Ok((resp, t0.elapsed().as_secs_f64() * 1000.0))
    }

    pub async fn get_pilot(&self, ip: &str) -> Result<WizBulbState> {
        let (raw_pilot, rtt_ms) = self
            .send_udp_command(ip, &json!({ "method": "getPilot", "params": {} }))
            .await?;
        Ok(WizBulbState {
            ip: ip.to_string(),
            raw_pilot,
            rtt_ms,
        })
    }

    pub async fn set_pilot(&self, ip: &str, params: Value) -> Result<f64> {
        let (_, rtt_ms) = self
            .send_udp_command(ip, &json!({ "method": "setPilot", "params": params }))
            .await?;
        Ok(rtt_ms)
    }

    /// Gentle 3-second Breathing Signal on the designated signal bulb (#593 — NEVER flashing/strobe!).
    /// Reads exact current pilot state -> smoothly breathes into accent color -> cleanly restores prior state!
    pub async fn gentle_breathing_signal(&self, signal: BreathingSignal, duration_secs: f32) -> Result<(String, f64)> {
        let bulb = self
            .devices
            .bulbs
            .iter()
            .find(|b| b.signal_bulb)
            .or_else(|| self.devices.bulbs.first())
            .context("No WiZ bulbs configured")?;

        let rgb = match signal {
            BreathingSignal::LeaveAmber => self.devices.signals.leave_amber,
            BreathingSignal::VipCyan => self.devices.signals.vip_cyan,
            BreathingSignal::UrgentCoral => self.devices.signals.urgent_coral,
        };

        let prior = self.get_pilot(&bulb.ip).await?;
        let rtt = prior.rtt_ms;
        let prior_res = prior.raw_pilot.get("result").cloned().unwrap_or(json!({}));

        // Gentle ramp up (no strobe: 3 smooth dimming steps over ~duration_secs)
        let step_ms = ((duration_secs * 1000.0) / 4.0).max(250.0) as u64;
        for dim in [25_u8, 55_u8, 35_u8] {
            let _ = self
                .set_pilot(
                    &bulb.ip,
                    json!({ "state": true, "r": rgb[0], "g": rgb[1], "b": rgb[2], "dimming": dim }),
                )
                .await;
            tokio::time::sleep(Duration::from_millis(step_ms)).await;
        }

        // Restore exact prior bulb state cleanly!
        let was_on = prior_res.get("state").and_then(|v| v.as_bool()).unwrap_or(false);
        let mut restore = serde_json::Map::new();
        restore.insert("state".into(), json!(was_on));
        if was_on {
            for k in ["r", "g", "b", "c", "w", "temp", "dimming", "sceneId"] {
                if let Some(v) = prior_res.get(k) {
                    restore.insert(k.into(), v.clone());
                }
            }
        }
        let _ = self.set_pilot(&bulb.ip, Value::Object(restore)).await;

        Ok((bulb.ip.clone(), rtt))
    }

    pub async fn apply_scene(&self, target: &str, scene_name: &str) -> Result<Vec<String>> {
        let scene = self
            .devices
            .scenes
            .get(scene_name)
            .with_context(|| format!("Unknown WiZ scene '{scene_name}'"))?;
        let mut params = serde_json::Map::new();
        params.insert("state".into(), json!(true));
        if let Some(t) = scene.temp { params.insert("temp".into(), json!(t)); }
        if let Some(d) = scene.dimming { params.insert("dimming".into(), json!(d)); }
        if let (Some(r), Some(g), Some(b)) = (scene.r, scene.g, scene.b) {
            params.insert("r".into(), json!(r));
            params.insert("g".into(), json!(g));
            params.insert("b".into(), json!(b));
        }
        if let Some(sid) = scene.scene_id { params.insert("sceneId".into(), json!(sid)); }

        let mut updated = Vec::new();
        for bulb in &self.devices.bulbs {
            if target == "all" || bulb.name == target || bulb.alias.iter().any(|a| a == target) {
                let rtt = self.set_pilot(&bulb.ip, Value::Object(params.clone())).await?;
                updated.push(format!("{} ({}) in {:.1} ms", bulb.name, bulb.ip, rtt));
            }
        }
        Ok(updated)
    }
}
