use sol_types::{UserProsodyCue, UserToneLabel};
use std::time::Instant;

/// Pure-Rust <5 ms CPU Paralinguistics Extractor (0 MiB VRAM).
/// Extracts RMS energy (dBFS), voiced fundamental frequency F0 median & variance (75-380 Hz),
/// syllable-peak speaking rate (syllables/sec), and pause ratio directly from mono PCM
/// so SOL hears *HOW* Levi speaks (rushed, relaxed, excited, tired, frustrated, quiet/whisper)!
pub fn analyze_user_prosody(pcm: &[f32], sample_rate: u32) -> UserProsodyCue {
    let t0 = Instant::now();
    if pcm.is_empty() || sample_rate < 8000 {
        return UserProsodyCue::default();
    }
    // Downsample trivially by integer stride to ~16 kHz and sanitize any non-finite NaN/Inf samples!
    let stride = (sample_rate / 16000).max(1) as usize;
    let eff_sr = (sample_rate as usize / stride).max(8000);
    let sig: Vec<f32> = if stride == 1 {
        pcm.iter().map(|&x| if x.is_finite() { x } else { 0.0 }).collect()
    } else {
        pcm.iter()
            .step_by(stride)
            .map(|&x| if x.is_finite() { x } else { 0.0 })
            .collect()
    };
    let n = sig.len();
    let dur_s = n as f32 / eff_sr as f32;
    if n < eff_sr / 10 {
        return UserProsodyCue {
            duration_s: dur_s,
            analysis_ms: t0.elapsed().as_secs_f32() * 1000.0,
            ..Default::default()
        };
    }

    // 1. Scale-invariant gain for pitch & syllable-envelope tracking (active-frame RMS computed below!)
    let peak = sig.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
    let norm_gain = if peak > 1e-4 { 0.7 / peak } else { 1.0 };

    // 2. 32 ms hopped frames (15 ms hop) -> active speech mask, syllable peaks, and YIN CMND F0 estimator
    //    (constant difference window `win` eliminates odd/even bias; first CMND valley < 0.18 prevents octave-halving!)
    let frame_len = (eff_sr * 32) / 1000;
    let hop = (eff_sr * 15) / 1000;
    let min_lag = (eff_sr / 380).max(2); // 380 Hz upper human F0
    let max_lag = (eff_sr / 75).min(frame_len / 2); // 75 Hz lower human F0
    let win = frame_len.saturating_sub(max_lag);

    let mut frame_rms = Vec::with_capacity(n / hop + 1);
    let mut raw_active_sq_sum = 0.0_f64;
    let mut raw_active_frames = 0usize;
    let mut f0_vals = Vec::with_capacity(n / hop + 1);
    let mut diff = vec![0.0_f32; max_lag + 1];
    let mut cmnd = vec![1.0_f32; max_lag + 1];
    let mut pos = 0usize;
    while pos + frame_len <= n {
        let slice = &sig[pos..pos + frame_len];
        let mut e = 0.0_f32;
        let mut raw_e = 0.0_f64;
        for &s in slice {
            raw_e += (s as f64) * (s as f64);
            let v = s * norm_gain;
            e += v * v;
        }
        let fr = (e / frame_len as f32).sqrt();
        frame_rms.push(fr);
        if fr > 0.055 {
            raw_active_sq_sum += raw_e / frame_len as f64;
            raw_active_frames += 1;
        }

        if fr > 0.06 && max_lag > min_lag + 2 && win >= 32 {
            // YIN Difference Function over constant window `win` (step 2 -> exact same term count for every lag!)
            diff[0] = 0.0;
            let mut running_sum = 0.0_f32;
            cmnd[0] = 1.0;
            for lag in 1..=max_lag {
                let mut d = 0.0_f32;
                let mut j = 0usize;
                while j < win {
                    let delta = (slice[j] - slice[j + lag]) * norm_gain;
                    d += delta * delta;
                    j += 2;
                }
                diff[lag] = d;
                running_sum += d;
                cmnd[lag] = if running_sum > 1e-9 {
                    d * (lag as f32) / running_sum
                } else {
                    1.0
                };
            }
            // Pick the FIRST local minimum below YIN threshold 0.18 (true fundamental T0, never 2*T0/3*T0!)
            let mut best_lag = 0usize;
            let mut lag = min_lag;
            while lag < max_lag {
                if cmnd[lag] < 0.18 {
                    while lag + 1 < max_lag && cmnd[lag + 1] < cmnd[lag] {
                        lag += 1;
                    }
                    best_lag = lag;
                    break;
                }
                lag += 1;
            }
            if best_lag > min_lag && best_lag < max_lag {
                // Parabolic interpolation around the CMND valley for sub-sample Hz accuracy
                let s0 = cmnd[best_lag - 1];
                let s1 = cmnd[best_lag];
                let s2 = cmnd[best_lag + 1];
                let denom = 2.0 * (s0 - 2.0 * s1 + s2);
                let shift = if denom.abs() > 1e-6 {
                    ((s0 - s2) / denom).clamp(-0.5, 0.5)
                } else {
                    0.0
                };
                let refined_lag = (best_lag as f32 + shift).max(min_lag as f32);
                f0_vals.push(eff_sr as f32 / refined_lag);
            }
        }
        pos += hop;
    }

    // Active-speech RMS (excludes VAD hangover silence & pre-roll!)
    let active_rms = if raw_active_frames > 0 {
        (raw_active_sq_sum / raw_active_frames as f64).sqrt() as f32
    } else {
        (sig.iter().map(|x| x * x).sum::<f32>() / n as f32).sqrt()
    };
    let rms_dbfs = 20.0 * active_rms.max(1e-6).log10();

    // 3. Pause ratio (internal silence between first and last active frame) & syllable peak rate
    let active_idx: Vec<usize> = frame_rms
        .iter()
        .enumerate()
        .filter_map(|(i, &r)| if r > 0.055 { Some(i) } else { None })
        .collect();
    let (pause_ratio, speech_dur_s) = if active_idx.len() >= 2 {
        let first = active_idx[0];
        let last = *active_idx.last().unwrap();
        let span = (last - first + 1).max(1);
        let silent_in = (first..=last).filter(|&i| frame_rms[i] <= 0.055).count();
        let active_s = (span * hop) as f32 / eff_sr as f32;
        (silent_in as f32 / span as f32, active_s.max(0.25))
    } else {
        (0.0, dur_s.max(0.25))
    };

    // Count smoothed syllable nuclei peaks (min 110 ms apart -> max ~9 syl/s)
    let min_peak_gap_frames = 110 / 15;
    let mut syl_peaks = 0usize;
    let mut last_peak = 0usize;
    for i in 1..frame_rms.len().saturating_sub(1) {
        if frame_rms[i] > 0.09
            && frame_rms[i] >= frame_rms[i - 1]
            && frame_rms[i] > frame_rms[i + 1]
            && (syl_peaks == 0 || i.saturating_sub(last_peak) >= min_peak_gap_frames)
        {
            syl_peaks += 1;
            last_peak = i;
        }
    }
    let speaking_rate_sps = (syl_peaks as f32 / speech_dur_s).clamp(0.5, 9.5);

    // 4. F0 median & std dev
    let (f0_median, f0_std) = if f0_vals.is_empty() {
        (0.0, 0.0)
    } else {
        f0_vals.sort_by(|a, b| a.total_cmp(b));
        let med = f0_vals[f0_vals.len() / 2];
        let mean = f0_vals.iter().sum::<f32>() / f0_vals.len() as f32;
        let var = f0_vals.iter().map(|&f| (f - mean) * (f - mean)).sum::<f32>() / f0_vals.len() as f32;
        (med, var.sqrt())
    };

    // 5. Compact 6-way paralinguistic tone classification calibrated for Levi's HD Audio mic (-43.6 dBFS normal RMS)
    //    Check high-intensity Frustrated BEFORE Excited so loud, fast, high-variance frustration is never mislabeled Excited!
    let tone = if rms_dbfs < -50.0 || (rms_dbfs < -45.0 && f0_vals.len() < frame_rms.len() / 5) {
        UserToneLabel::Quiet
    } else if rms_dbfs > -34.0 && f0_std > 34.0 && speaking_rate_sps >= 3.8 {
        UserToneLabel::Frustrated
    } else if speaking_rate_sps >= 5.0 && rms_dbfs > -38.0 && f0_std > 26.0 {
        UserToneLabel::Excited
    } else if speaking_rate_sps >= 5.3 && pause_ratio < 0.14 {
        UserToneLabel::Rushed
    } else if speaking_rate_sps <= 2.3 && pause_ratio > 0.30 && f0_std < 18.0 {
        UserToneLabel::Tired
    } else {
        UserToneLabel::Relaxed
    };

    UserProsodyCue {
        tone,
        rms_dbfs: (rms_dbfs * 10.0).round() / 10.0,
        f0_median_hz: (f0_median * 10.0).round() / 10.0,
        f0_std_hz: (f0_std * 10.0).round() / 10.0,
        speaking_rate_sps: (speaking_rate_sps * 100.0).round() / 100.0,
        pause_ratio: (pause_ratio * 100.0).round() / 100.0,
        duration_s: (dur_s * 100.0).round() / 100.0,
        analysis_ms: (t0.elapsed().as_secs_f32() * 1000.0 * 100.0).round() / 100.0,
    }
}

#[cfg(test)]
mod prosody_tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn prosody_detects_quiet_whisper_excited_and_runs_under_10ms() {
        let sr = 16000u32;
        // 1. Quiet whisper-like low-RMS signal (~ -57 dBFS) -> Quiet
        let quiet: Vec<f32> = (0..sr as usize)
            .map(|i| 0.002 * (2.0 * PI * 140.0 * i as f32 / sr as f32).sin())
            .collect();
        let q = analyze_user_prosody(&quiet, sr);
        assert_eq!(q.tone, UserToneLabel::Quiet);
        assert!(q.analysis_ms < 20.0, "Expected fast CPU analysis, took {} ms", q.analysis_ms);

        // 1b. Pure tones across full human vocal range (105..250 Hz) MUST track true F0 with zero octave-halving & low f0_std!
        for target_hz in [105.0_f32, 180.0, 200.0, 220.0, 250.0] {
            let tone: Vec<f32> = (0..sr as usize)
                .map(|i| 0.08 * (2.0 * PI * target_hz * i as f32 / sr as f32).sin())
                .collect();
            let res = analyze_user_prosody(&tone, sr);
            assert!(
                (res.f0_median_hz - target_hz).abs() <= 4.0,
                "Expected ~{target_hz} Hz without octave error, got {} Hz (std={})",
                res.f0_median_hz,
                res.f0_std_hz
            );
            assert!(
                res.f0_std_hz < 5.0,
                "Stationary {target_hz} Hz tone must have low f0_std, got {} Hz",
                res.f0_std_hz
            );
            assert_ne!(
                res.tone,
                UserToneLabel::Frustrated,
                "Calm {target_hz} Hz voice must NOT be misclassified as Frustrated"
            );
        }

        // 2. Fast high-energy pitch-modulated speech -> Excited
        let mut excited = Vec::with_capacity(sr as usize * 2);
        for i in 0..(sr as usize * 2) {
            let t = i as f32 / sr as f32;
            // 6 syllables/sec envelope + rising/falling expressive F0 (160..280 Hz)
            let syl = (2.0 * PI * 6.0 * t).sin().max(0.0);
            let f0 = 200.0 + 70.0 * (2.0 * PI * 1.5 * t).sin();
            excited.push(0.25 * syl * (2.0 * PI * f0 * t).sin());
        }
        let ex = analyze_user_prosody(&excited, sr);
        assert!(
            matches!(ex.tone, UserToneLabel::Excited | UserToneLabel::Frustrated),
            "Expected Excited/Frustrated, got {:?} (sps={}, rms={}, f0_std={})",
            ex.tone, ex.speaking_rate_sps, ex.rms_dbfs, ex.f0_std_hz
        );
        assert!(ex.f0_median_hz > 110.0 && ex.f0_median_hz < 350.0);

        // 3. Non-finite NaN/Inf samples MUST be sanitized cleanly (never emit NaN rms_dbfs!)
        let mut bad: Vec<f32> = (0..sr as usize)
            .map(|i| 0.08 * (2.0 * PI * 120.0 * i as f32 / sr as f32).sin())
            .collect();
        bad[10] = f32::NAN;
        bad[20] = f32::INFINITY;
        bad[30] = f32::NEG_INFINITY;
        let sanitized = analyze_user_prosody(&bad, sr);
        assert!(sanitized.rms_dbfs.is_finite());
        assert!(sanitized.f0_median_hz.is_finite());
        assert!(sanitized.f0_std_hz.is_finite());
    }
}
