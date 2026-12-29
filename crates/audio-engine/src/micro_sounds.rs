use std::f32::consts::PI;

#[derive(Debug, Clone, Copy)]
pub enum OrganicSoundKind {
    WakeTap,      // Ultra-short 28 ms soft wooden glass tap (#649)
    ThinkingChime,// Soft 35 ms muted dual harmonic (#396)
    ActionDone,   // Warm ascending soft pop
    MutedSoft,    // Gentle descending low tap
}

/// Generates ultra-subtle, Apple-minimalist organic acoustic micro-sounds in RAM (0 disk I/O, #649)
pub fn synthesize_micro_sound(kind: OrganicSoundKind, sample_rate: u32) -> Vec<f32> {
    let (dur_ms, f0, f1, amp) = match kind {
        OrganicSoundKind::WakeTap => (28.0_f32, 520.0_f32, 680.0_f32, 0.14_f32),
        OrganicSoundKind::ThinkingChime => (36.0, 440.0, 554.37, 0.11),
        OrganicSoundKind::ActionDone => (45.0, 587.33, 880.0, 0.12),
        OrganicSoundKind::MutedSoft => (32.0, 392.0, 293.66, 0.10),
    };
    let n = ((sample_rate as f32) * (dur_ms / 1000.0)) as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f32 / sample_rate as f32;
        let norm = i as f32 / n.max(1) as f32;
        // Fast attack (4 ms), exponential organic decay
        let env = (norm / 0.12).min(1.0) * (-5.5 * norm).exp();
        let freq = f0 + (f1 - f0) * norm;
        let s = (2.0 * PI * freq * t).sin() + 0.25 * (2.0 * PI * freq * 2.0 * t).sin();
        out.push(s * env * amp);
    }
    out
}

/// Generates seamless soft ambient background soundscape block (warm filtered pink-rain / fireplace, #652)
pub fn synthesize_ambient_rain_block(samples: usize, seed: &mut u64, gain: f32) -> Vec<f32> {
    let mut b0 = 0.0_f32;
    let mut b1 = 0.0_f32;
    let mut b2 = 0.0_f32;
    let mut out = Vec::with_capacity(samples);
    for _ in 0..samples {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let white = (((*seed >> 33) as f32) / (u32::MAX as f32)) * 2.0 - 1.0;
        b0 = 0.99765 * b0 + white * 0.0990460;
        b1 = 0.96300 * b1 + white * 0.2965164;
        b2 = 0.57000 * b2 + white * 1.0526913;
        let pink = (b0 + b1 + b2 + white * 0.1848) * 0.08 * gain;
        out.push(pink.clamp(-0.5, 0.5));
    }
    out
}
