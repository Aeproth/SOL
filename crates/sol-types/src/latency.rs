use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::Instant;

/// Zero-overhead end-to-end pipeline profiler (#181, Production Safeguard #7)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnLatencyReport {
    pub turn_id: String,
    pub audio_dsp_ms: f64,
    pub vad_speaker_ms: f64,
    pub stt_ms: f64,
    pub asd_gate_ms: f64,
    pub router_ttft_ms: f64,
    pub router_total_ms: f64,
    pub tts_ttfa_ms: f64,
    pub ipc_transfer_ms: f64,
    pub total_voice_to_voice_ms: f64,
    pub tier: String,
    pub engine: String,
}

pub struct TurnTimer {
    start: Instant,
    last: Instant,
    pub report: TurnLatencyReport,
}

impl TurnTimer {
    pub fn start(turn_id: impl Into<String>) -> Self {
        let now = Instant::now();
        Self {
            start: now,
            last: now,
            report: TurnLatencyReport {
                turn_id: turn_id.into(),
                ..Default::default()
            },
        }
    }

    pub fn mark_audio_dsp(&mut self) {
        self.report.audio_dsp_ms = self.lap_ms();
    }
    pub fn mark_vad_speaker(&mut self) {
        self.report.vad_speaker_ms = self.lap_ms();
    }
    pub fn mark_stt(&mut self) {
        self.report.stt_ms = self.lap_ms();
    }
    pub fn mark_asd(&mut self) {
        self.report.asd_gate_ms = self.lap_ms();
    }
    pub fn mark_router_ttft(&mut self) {
        self.report.router_ttft_ms = self.lap_ms();
    }
    pub fn mark_tts_ttfa(&mut self) {
        self.report.tts_ttfa_ms = self.lap_ms();
    }

    pub fn finish(mut self) -> TurnLatencyReport {
        self.report.total_voice_to_voice_ms = self.start.elapsed().as_secs_f64() * 1000.0;
        self.report
    }

    fn lap_ms(&mut self) -> f64 {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64() * 1000.0;
        self.last = now;
        dt
    }
}

pub struct LatencyHistory {
    ring: Mutex<VecDeque<TurnLatencyReport>>,
    cap: usize,
}

impl LatencyHistory {
    pub fn new(cap: usize) -> Self {
        Self {
            ring: Mutex::new(VecDeque::with_capacity(cap)),
            cap,
        }
    }

    pub fn push(&self, report: TurnLatencyReport) {
        let mut g = self.ring.lock();
        if g.len() >= self.cap {
            g.pop_front();
        }
        g.push_back(report);
    }

    pub fn snapshot(&self) -> Vec<TurnLatencyReport> {
        self.ring.lock().iter().cloned().collect()
    }
}
