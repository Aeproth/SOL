use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Smooth ~200 ms Audio Ducking controller (#148, #394, #650)
/// Gently lowers background Spotify/YouTube/Game volume when Sol speaks, and fades smoothly back up.
pub struct SmoothAudioDucker {
    target_gain: f32,
    fade_ms: u32,
    is_ducked: Arc<AtomicBool>,
}

impl SmoothAudioDucker {
    pub fn new(target_gain: f32, fade_ms: u32) -> Self {
        Self {
            target_gain: target_gain.clamp(0.05, 0.8),
            fade_ms: fade_ms.clamp(50, 1000),
            is_ducked: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Computes smooth cosine-eased gain ramp steps for WASAPI session modulation
    pub fn fade_ramp_steps(&self, ducking_down: bool, steps: usize) -> Vec<f32> {
        let s = steps.max(4);
        let (start, end) = if ducking_down {
            (1.0_f32, self.target_gain)
        } else {
            (self.target_gain, 1.0_f32)
        };
        (0..=s)
            .map(|i| {
                let t = i as f32 / s as f32;
                let eased = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
                start + (end - start) * eased
            })
            .collect()
    }

    pub fn step_delay(&self, steps: usize) -> Duration {
        Duration::from_millis((self.fade_ms as u64 / steps.max(1) as u64).max(5))
    }

    pub fn set_ducked(&self, ducked: bool) {
        self.is_ducked.store(ducked, Ordering::SeqCst);
    }

    pub fn is_ducked(&self) -> bool {
        self.is_ducked.load(Ordering::SeqCst)
    }
}
