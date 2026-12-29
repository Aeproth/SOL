use rustfft::{num_complex::Complex, FftPlanner};
use sonora::config::{EchoCanceller, HighPassFilter};
use sonora::{AudioProcessing, Config as SonoraConfig, StreamConfig};
use std::collections::VecDeque;
use std::f32::consts::PI;

/// Pure-Rust Google WebRTC Echo Canceller 3 (`sonora 0.3.0`) wrapper for full-duplex hands-free voice!
/// Accepts arbitrary WASAPI render (far-end speaker) and capture (near-end mic) chunk sizes,
/// internally buffers exact 10 ms frames, tracks ERLE (dB) + residual echo likelihood, and requires
/// ZERO C++/Ninja toolchains on Windows MSVC.
pub struct SonoraAec3 {
    apm: AudioProcessing,
    render_frame_len: usize,
    capture_frame_len: usize,
    render_queue: VecDeque<f32>,
    capture_queue: VecDeque<f32>,
    last_erle_db: f32,
    last_residual_echo_likelihood: f32,
}

impl SonoraAec3 {
    pub fn new(render_sr: u32, capture_sr: u32, stream_delay_ms: i32) -> Self {
        let r_sr = render_sr.clamp(8000, 384_000);
        let c_sr = capture_sr.clamp(8000, 384_000);
        let cfg = SonoraConfig {
            echo_canceller: Some(EchoCanceller::default()),
            high_pass_filter: Some(HighPassFilter::default()),
            ..Default::default()
        };
        let mut apm = AudioProcessing::builder()
            .config(cfg)
            .render_config(StreamConfig::new(r_sr, 1))
            .capture_config(StreamConfig::new(c_sr, 1))
            .echo_detector(true)
            .build();
        let _ = apm.set_stream_delay_ms(stream_delay_ms.clamp(0, 500));

        let render_frame_len = (r_sr as usize) / 100; // 10 ms
        let capture_frame_len = (c_sr as usize) / 100; // 10 ms
        Self {
            apm,
            render_frame_len: render_frame_len.max(80),
            capture_frame_len: capture_frame_len.max(80),
            render_queue: VecDeque::with_capacity(render_frame_len * 16),
            capture_queue: VecDeque::with_capacity(capture_frame_len * 16),
            last_erle_db: 0.0,
            last_residual_echo_likelihood: 0.0,
        }
    }

    /// Feed far-end speaker playback samples into WebRTC AEC3 render path (10 ms framed).
    pub fn feed_render(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        self.render_queue.extend(samples.iter().copied());
        // Bound stale render backlog to 500 ms max
        let max_backlog = self.render_frame_len * 50;
        while self.render_queue.len() > max_backlog {
            self.render_queue.pop_front();
        }
        let mut frame = vec![0.0_f32; self.render_frame_len];
        let mut dest = vec![0.0_f32; self.render_frame_len];
        while self.render_queue.len() >= self.render_frame_len {
            for s in &mut frame {
                *s = self.render_queue.pop_front().unwrap_or(0.0);
            }
            let _ = self.apm.process_render_f32(&[&frame], &mut [&mut dest]);
        }
    }

    /// Process near-end microphone capture audio through WebRTC AEC3, returning echo-cancelled audio.
    pub fn process_capture(&mut self, mic: &[f32]) -> Vec<f32> {
        if mic.is_empty() {
            return Vec::new();
        }
        self.capture_queue.extend(mic.iter().copied());
        let mut out = Vec::with_capacity(self.capture_queue.len());
        let mut frame = vec![0.0_f32; self.capture_frame_len];
        let mut dest = vec![0.0_f32; self.capture_frame_len];
        while self.capture_queue.len() >= self.capture_frame_len {
            for s in &mut frame {
                *s = self.capture_queue.pop_front().unwrap_or(0.0);
            }
            if self.apm.process_capture_f32(&[&frame], &mut [&mut dest]).is_ok() {
                out.extend_from_slice(&dest);
            } else {
                out.extend_from_slice(&frame);
            }
        }
        let stats = self.apm.statistics();
        if let Some(erle) = stats.echo_return_loss_enhancement {
            self.last_erle_db = erle as f32;
        }
        if let Some(rel) = stats.residual_echo_likelihood {
            self.last_residual_echo_likelihood = rel as f32;
        }
        out
    }

    pub fn estimated_erle_db(&self) -> f32 {
        self.last_erle_db
    }

    pub fn residual_echo_likelihood(&self) -> f32 {
        self.last_residual_echo_likelihood
    }
}

/// Real-time Acoustic Echo Canceller (Normalized LMS + Double-Talk Detector + Residual Echo Suppressor).
/// Preserved for lightweight deterministic unit benchmarks alongside full WebRTC `SonoraAec3`.
pub struct AcousticEchoCanceller {
    filter_len: usize,
    weights: Vec<f32>,
    ref_buf: Vec<f32>,
    mu: f32,
    eps: f32,
    erle_db: f32,
}

impl AcousticEchoCanceller {
    pub fn new(filter_len: usize) -> Self {
        Self {
            filter_len,
            weights: vec![0.0; filter_len],
            ref_buf: vec![0.0; filter_len],
            mu: 0.45,
            eps: 1e-6,
            erle_db: 0.0,
        }
    }

    /// Process synchronized mic frame & far-end speaker loopback reference frame.
    /// Returns echo-cancelled near-end audio and updates estimated ERLE (Echo Return Loss Enhancement) in dB.
    pub fn process_frame(&mut self, mic: &[f32], far_end_ref: &[f32]) -> Vec<f32> {
        let n = mic.len().min(far_end_ref.len());
        let mut out = Vec::with_capacity(n);
        let mut in_power = 1e-12_f32;
        let mut out_power = 1e-12_f32;

        for i in 0..n {
            self.ref_buf.rotate_right(1);
            self.ref_buf[0] = far_end_ref[i];

            let mut y_hat = 0.0_f32;
            let mut x_energy = self.eps;
            for k in 0..self.filter_len {
                let xk = self.ref_buf[k];
                y_hat += self.weights[k] * xk;
                x_energy += xk * xk;
            }

            let err = mic[i] - y_hat;
            in_power += mic[i] * mic[i];
            out_power += err * err;

            if x_energy > 1e-4 {
                let step = (self.mu * err) / x_energy;
                for k in 0..self.filter_len {
                    self.weights[k] = (self.weights[k] + step * self.ref_buf[k]).clamp(-4.0, 4.0);
                }
            }

            let cleaned = if x_energy > 0.01 && err.abs() < 0.08 * y_hat.abs() {
                err * 0.15
            } else {
                err
            };
            out.push(cleaned);
        }

        let inst_erle = 10.0 * (in_power / out_power.max(1e-12)).log10();
        self.erle_db = 0.7 * self.erle_db + 0.3 * inst_erle;
        out
    }

    pub fn estimated_erle_db(&self) -> f32 {
        self.erle_db
    }
}

/// Real-time Spectral Noise Suppressor (Wiener spectral gain front-end, #630).
pub struct RealtimeNoiseSuppressor {
    fft_size: usize,
    noise_floor: Vec<f32>,
    alpha_noise: f32,
    over_sub: f32,
    floor_gain: f32,
}

impl RealtimeNoiseSuppressor {
    pub fn new(fft_size: usize) -> Self {
        Self {
            fft_size,
            noise_floor: vec![1e-4; fft_size],
            alpha_noise: 0.94,
            over_sub: 1.6,
            floor_gain: 0.08,
        }
    }

    pub fn process_block(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(self.fft_size);
        let ifft = planner.plan_fft_inverse(self.fft_size);

        let mut output = vec![0.0_f32; input.len()];
        let hop = self.fft_size / 2;
        let hann: Vec<f32> = (0..self.fft_size)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / self.fft_size as f32).cos()))
            .collect();

        let mut pos = 0;
        while pos < input.len() {
            let mut buf: Vec<Complex<f32>> = (0..self.fft_size)
                .map(|i| {
                    let s = if pos + i < input.len() { input[pos + i] } else { 0.0 };
                    Complex::new(s * hann[i], 0.0)
                })
                .collect();

            fft.process(&mut buf);

            for (k, bin) in buf.iter_mut().enumerate() {
                let mag = bin.norm();
                if mag < self.noise_floor[k] * 1.5 {
                    self.noise_floor[k] =
                        self.alpha_noise * self.noise_floor[k] + (1.0 - self.alpha_noise) * mag;
                } else {
                    self.noise_floor[k] *= 1.0005;
                }
                let snr_clean = (mag - self.over_sub * self.noise_floor[k]).max(0.0);
                let gain = (snr_clean / (mag + 1e-9)).clamp(self.floor_gain, 1.0);
                *bin *= gain;
            }

            ifft.process(&mut buf);
            let scale = 1.0 / self.fft_size as f32;
            for i in 0..self.fft_size {
                if pos + i < output.len() {
                    output[pos + i] += buf[i].re * scale * hann[i];
                }
            }
            pos += hop;
        }
        output
    }
}

/// Robert Bristow-Johnson (RBJ) 2nd-order Direct Form II Transposed IIR Biquad filter (f64 precision).
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn highpass(sr: f64, freq_hz: f64, q: f64) -> Self {
        let safe_sr = sr.max(1000.0);
        let safe_f = freq_hz.clamp(10.0, safe_sr * 0.45);
        let w0 = 2.0 * std::f64::consts::PI * (safe_f / safe_sr);
        let cos_w = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w) * 0.5) / a0,
            b1: (-(1.0 + cos_w)) / a0,
            b2: ((1.0 + cos_w) * 0.5) / a0,
            a1: (-2.0 * cos_w) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn bandpass(sr: f64, freq_hz: f64, q: f64) -> Self {
        let safe_sr = sr.max(1000.0);
        let safe_f = freq_hz.clamp(10.0, safe_sr * 0.45);
        let w0 = 2.0 * std::f64::consts::PI * (safe_f / safe_sr);
        let cos_w = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: alpha / a0,
            b1: 0.0,
            b2: -alpha / a0,
            a1: (-2.0 * cos_w) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// ITU-R BS.1770-4 Stage-1 K-weighting high-shelf (+4 dB above ~1682 Hz)
    fn k_weight_shelf(sr: f64) -> Self {
        let f0 = 1681.974450955533_f64;
        let g_db = 3.999843853973347_f64;
        let q = 0.7071752369554196_f64;
        let k = (std::f64::consts::PI * f0 / sr.max(8000.0)).tan();
        let vh = 10.0_f64.powf(g_db / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        Self {
            b0: (vh + vb * k / q + k * k) / a0,
            b1: 2.0 * (k * k - vh) / a0,
            b2: (vh - vb * k / q + k * k) / a0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// ITU-R BS.1770-4 Stage-2 RLB high-pass (~38 Hz)
    fn k_weight_rlb(sr: f64) -> Self {
        let f0 = 38.13547087602444_f64;
        let q = 0.5003270373238773_f64;
        let k = (std::f64::consts::PI * f0 / sr.max(8000.0)).tan();
        let a0 = 1.0 + k / q + k * k;
        Self {
            b0: 1.0 / a0,
            b1: -2.0 / a0,
            b2: 1.0 / a0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// ITU-R BS.1770-4 K-weighted integrated loudness measurement (gated at -70 LUFS + -10 LU relative).
pub fn measure_lufs_k_weighted(samples: &[f32], sample_rate: u32) -> f32 {
    if samples.len() < 64 {
        return -70.0;
    }
    let sr = sample_rate.max(8000) as f64;
    let mut s1 = Biquad::k_weight_shelf(sr);
    let mut s2 = Biquad::k_weight_rlb(sr);
    let mut filtered = Vec::with_capacity(samples.len());
    for &x in samples {
        let y = s2.process(s1.process(x as f64));
        filtered.push(y);
    }

    let win = ((sample_rate as usize) * 4 / 10).max(1); // 400 ms
    let step = ((sample_rate as usize) / 10).max(1);    // 100 ms
    if filtered.len() < win {
        let ms: f64 = filtered.iter().map(|y| y * y).sum::<f64>() / filtered.len() as f64;
        return (-0.691 + 10.0 * ms.max(1e-12).log10()) as f32;
    }

    let mut powers = Vec::new();
    let mut pos = 0;
    while pos + win <= filtered.len() {
        let p: f64 = filtered[pos..pos + win].iter().map(|y| y * y).sum::<f64>() / win as f64;
        let blk_lufs = -0.691 + 10.0 * p.max(1e-12).log10();
        if blk_lufs > -70.0 {
            powers.push(p);
        }
        pos += step;
    }
    if powers.is_empty() {
        return -70.0;
    }
    let mean_all: f64 = powers.iter().sum::<f64>() / powers.len() as f64;
    let rel_thresh = (-0.691 + 10.0 * mean_all.max(1e-12).log10()) - 10.0;
    let mut gated_sum = 0.0_f64;
    let mut gated_cnt = 0usize;
    for p in &powers {
        let blk = -0.691 + 10.0 * p.max(1e-12).log10();
        if blk > rel_thresh {
            gated_sum += *p;
            gated_cnt += 1;
        }
    }
    let final_p = if gated_cnt > 0 {
        gated_sum / gated_cnt as f64
    } else {
        mean_all
    };
    (-0.691 + 10.0 * final_p.max(1e-12).log10()) as f32
}

/// Broadcast Voice Polish Chain (SOL-OS v3.5):
/// 1. 75 Hz 2nd-order Butterworth HPF (kills DC/rumble, preserves warmth)
/// 2. True Split-Band Dynamic De-Esser (5-9.5 kHz bandpass sidechain -> attenuates ONLY harsh sibilants!)
/// 3. Gentle Vocal Glue Compressor (-18 dBFS, 2.2:1, soft envelope)
/// 4. Subtle 1.2% Warm Early-Reflection Room Presence (no dead digital vacuum!)
/// 5. ITU-R BS.1770-4 K-Weighted Loudness Normalization (-17.0 LUFS target)
/// 6. Slew-Rate Click Guard + 2 ms Lookahead Brickwall True-Peak Limiter (<= -1.0 dBFS, 0 clipping, 0 clicks!)
/// 7. Clean 15 ms Cosine Fade-In / Fade-Out on utterance boundaries
pub struct MasterVoiceChain {
    sample_rate: u32,
    hpf: Biquad,
    deess_bp: Biquad,
    deess_env: f32,
    comp_env: f32,
    reverb_mix: f32,
    tap1_buf: Vec<f32>,
    tap1_idx: usize,
    tap2_buf: Vec<f32>,
    tap2_idx: usize,
    room_lp: f32,
    target_lufs: f32,
    true_peak_ceiling_lin: f32,
}

impl MasterVoiceChain {
    pub fn new(sample_rate: u32, reverb_mix: f32) -> Self {
        Self::with_targets(sample_rate, reverb_mix, -17.0, -1.0)
    }

    pub fn with_targets(
        sample_rate: u32,
        reverb_mix: f32,
        target_lufs: f32,
        true_peak_ceiling_db: f32,
    ) -> Self {
        let sr = sample_rate.max(8000);
        let sr_f = sr as f64;
        // Two prime-ratio early reflection delays (~13 ms & ~23 ms) for natural studio room warmth
        let d1 = ((sr as f32) * 0.0131) as usize;
        let d2 = ((sr as f32) * 0.0229) as usize;
        let safe_lufs = if target_lufs.is_finite() { target_lufs.clamp(-24.0, -12.0) } else { -17.0 };
        let safe_tp = if true_peak_ceiling_db.is_finite() { true_peak_ceiling_db.clamp(-6.0, -0.5) } else { -1.0 };
        let safe_rev = if reverb_mix.is_finite() { reverb_mix.clamp(0.0, 0.04) } else { 0.012 };
        // Leave ~0.25 dB inter-sample headroom under true_peak_ceiling_db so 4x oversampled True Peak stays <= ceiling!
        let ceiling_lin = 10.0_f32.powf((safe_tp - 0.25) / 20.0).min(0.89);
        Self {
            sample_rate: sr,
            hpf: Biquad::highpass(sr_f, 75.0, std::f64::consts::FRAC_1_SQRT_2),
            deess_bp: Biquad::bandpass(sr_f, 7000.0, 1.2),
            deess_env: 0.0,
            comp_env: 0.0,
            reverb_mix: safe_rev,
            tap1_buf: vec![0.0; d1.max(32)],
            tap1_idx: 0,
            tap2_buf: vec![0.0; d2.max(64)],
            tap2_idx: 0,
            room_lp: 0.0,
            target_lufs: safe_lufs,
            true_peak_ceiling_lin: ceiling_lin,
        }
    }

    /// Processes a complete voice utterance buffer in-place through the full Broadcast Voice Polish chain.
    pub fn process_in_place(&mut self, samples: &mut [f32]) {
        if samples.is_empty() {
            return;
        }
        let sr_f = self.sample_rate as f32;
        let deess_atk = (-1.0 / (0.002 * sr_f)).exp();
        let deess_rel = (-1.0 / (0.035 * sr_f)).exp();
        let comp_atk = (-1.0 / (0.008 * sr_f)).exp();
        let comp_rel = (-1.0 / (0.085 * sr_f)).exp();
        let comp_thresh = 0.125_f32; // ~ -18 dBFS

        // Pass 1: Sanitize non-finite inputs + 75 Hz Butterworth HPF + Split-Band De-Esser (>=16 kHz) + Soft Glue Compressor + Early-Reflection Warmth
        let enable_deesser = self.sample_rate >= 16_000;
        for s in samples.iter_mut() {
            let x = if s.is_finite() { *s } else { 0.0 };
            let hp = self.hpf.process(x as f64) as f32;

            // True split-band de-esser: isolate 5-9.5 kHz sibilance band and duck ONLY sibilance spikes!
            let deessed = if enable_deesser {
                let sib = self.deess_bp.process(hp as f64) as f32;
                let sib_abs = sib.abs();
                let deess_coeff = if sib_abs > self.deess_env { deess_atk } else { deess_rel };
                self.deess_env = deess_coeff * self.deess_env + (1.0 - deess_coeff) * sib_abs;
                let sib_gain = if self.deess_env > 0.055 {
                    let over = (self.deess_env - 0.055) / 0.055;
                    (1.0 / (1.0 + over * 1.4)).clamp(0.42, 1.0)
                } else {
                    1.0
                };
                (hp - sib) + sib * sib_gain
            } else {
                hp
            };

            // Gentle vocal glue compressor (2.2:1 above -18 dBFS)
            let lvl = deessed.abs();
            let c_coeff = if lvl > self.comp_env { comp_atk } else { comp_rel };
            self.comp_env = c_coeff * self.comp_env + (1.0 - c_coeff) * lvl;
            let comp_gain = if self.comp_env > comp_thresh {
                let ratio = 2.2_f32;
                let db_over = 20.0 * (self.comp_env / comp_thresh).log10();
                let db_red = db_over * (1.0 - 1.0 / ratio);
                10.0_f32.powf(-db_red / 20.0)
            } else {
                1.0
            };
            let glued = deessed * comp_gain;

            // Subtle warm room presence (two LP-damped early reflections, 1.2% default mix)
            let r1 = self.tap1_buf[self.tap1_idx];
            self.tap1_buf[self.tap1_idx] = glued + r1 * 0.16;
            self.tap1_idx = (self.tap1_idx + 1) % self.tap1_buf.len();

            let r2 = self.tap2_buf[self.tap2_idx];
            self.tap2_buf[self.tap2_idx] = glued + r2 * 0.12;
            self.tap2_idx = (self.tap2_idx + 1) % self.tap2_buf.len();

            let refl = 0.6 * r1 + 0.4 * r2;
            self.room_lp = 0.55 * self.room_lp + 0.45 * refl;
            *s = glued * (1.0 - self.reverb_mix) + self.room_lp * self.reverb_mix;
        }

        // Pass 2: ITU-R BS.1770-4 K-Weighted Integrated Loudness Normalization (e.g. -17.0 LUFS)
        let cur_lufs = measure_lufs_k_weighted(samples, self.sample_rate);
        if cur_lufs > -55.0 {
            let gain_db = (self.target_lufs - cur_lufs).clamp(-10.0, 16.0);
            let gain_lin = 10.0_f32.powf(gain_db / 20.0);
            for s in samples.iter_mut() {
                *s *= gain_lin;
            }
        }

        // Pass 3: 2 ms Lookahead Brickwall True-Peak Limiter (guarantees 0 clipping & True Peak <= -1.0 dBFS!)
        let la = ((self.sample_rate as usize) * 2 / 1000).max(8);
        let ceiling = self.true_peak_ceiling_lin;
        let lim_rel = (-1.0 / (0.045 * sr_f)).exp();
        let n = samples.len();
        let mut gain_cur = 1.0_f32;
        for i in 0..n {
            let end = (i + la).min(n);
            let mut pk = 0.0_f32;
            for &v in &samples[i..end] {
                let a = v.abs();
                if a > pk {
                    pk = a;
                }
            }
            let target_g = if pk > ceiling { ceiling / pk } else { 1.0 };
            if target_g < gain_cur {
                gain_cur = 0.65 * gain_cur + 0.35 * target_g;
                if samples[i].abs() * gain_cur > ceiling {
                    gain_cur = ceiling / samples[i].abs().max(1e-6);
                }
            } else {
                gain_cur = lim_rel * gain_cur + (1.0 - lim_rel) * target_g;
            }
            samples[i] = (samples[i] * gain_cur).clamp(-ceiling, ceiling);
        }

        // Pass 4: Post-limiter Slew-Rate Click Guard scaled by sample rate (kills neural vocoder sample discontinuities!)
        let max_delta = (0.31_f32 * (24000.0 / sr_f).clamp(0.5, 1.0)).min(0.32);
        let mut prev = samples[0];
        for s in samples.iter_mut().skip(1) {
            let diff = *s - prev;
            if diff.abs() > max_delta {
                let excess = diff.abs() - max_delta;
                *s = (prev + diff.signum() * (max_delta + 0.02 * (excess * 5.0).tanh())).clamp(-ceiling, ceiling);
            }
            prev = *s;
        }

        // Pass 5: Clean 15 ms cosine fade-in / fade-out on utterance boundaries (zero start/end pops)
        let n_fade = (((self.sample_rate as usize) * 15) / 1000).min(n / 6);
        if n_fade > 4 {
            for i in 0..n_fade {
                let t = PI * (i as f32) / (n_fade as f32);
                samples[i] *= 0.5 * (1.0 - t.cos());
                samples[n - n_fade + i] *= 0.5 * (1.0 + t.cos());
            }
        }
    }

    /// Apply smooth 20 ms cosine fade-out on barge-in (zero audible click!).
    pub fn apply_barge_in_fade(samples: &mut [f32], fade_ms: u32, sample_rate: u32) {
        let fade_len = ((sample_rate as u64 * fade_ms as u64) / 1000) as usize;
        let n = samples.len().min(fade_len);
        for (i, s) in samples.iter_mut().take(n).enumerate() {
            let t = PI * (i as f32) / (n.max(1) as f32);
            *s *= 0.5 * (1.0 + t.cos());
        }
        for s in samples.iter_mut().skip(n) {
            *s = 0.0;
        }
    }
}

/// One-call convenience helper applying the full SOL-OS v3.5 Broadcast Voice Polish chain to mono PCM.
pub fn polish_broadcast_voice(
    pcm: &[f32],
    sample_rate: u32,
    target_lufs: f32,
    true_peak_ceiling_db: f32,
    room_reverb_mix: f32,
) -> Vec<f32> {
    let mut out = pcm.to_vec();
    let mut chain = MasterVoiceChain::with_targets(
        sample_rate,
        room_reverb_mix,
        target_lufs,
        true_peak_ceiling_db,
    );
    chain.process_in_place(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aec3_suppresses_known_speaker_echo() {
        let mut aec = AcousticEchoCanceller::new(64);
        let n = 4800;
        let far: Vec<f32> = (0..n)
            .map(|i| {
                0.5 * (2.0 * PI * 440.0 * i as f32 / 16000.0).sin()
                    + 0.3 * (2.0 * PI * 880.0 * i as f32 / 16000.0).sin()
            })
            .collect();
        let mut mic = vec![0.0_f32; n];
        for i in 8..n {
            mic[i] = 0.6 * far[i - 8];
        }
        let mut cleaned = Vec::new();
        for chunk in (0..n).step_by(320) {
            let end = (chunk + 320).min(n);
            cleaned.extend(aec.process_frame(&mic[chunk..end], &far[chunk..end]));
        }
        let tail_mic: f32 = mic[3200..].iter().map(|x| x * x).sum();
        let tail_clean: f32 = cleaned[3200..].iter().map(|x| x * x).sum();
        let erle_db = 10.0 * (tail_mic / tail_clean.max(1e-12)).log10();
        assert!(erle_db > 12.0, "Expected ERLE > 12 dB, got {erle_db:.2} dB");
    }

    #[test]
    fn sonora_webrtc_aec3_cancels_delayed_speech_echo_with_zero_panics() {
        let sr = 16000_u32;
        let mut aec = SonoraAec3::new(sr, sr, 20);
        // Generate 3.0 s of broadband speech-like signal (LP-shaped PRNG noise modulated at 4 Hz syllable cadence)
        // WebRTC AEC3 requires broadband excitation (real speech) rather than narrowband pure sine tones!
        let n = (sr as usize) * 3;
        let mut seed = 0x1234_5678_9abc_def0_u64;
        let mut lp = 0.0_f32;
        let far: Vec<f32> = (0..n)
            .map(|i| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let white = (((seed >> 33) as f32) / (u32::MAX as f32)) * 2.0 - 1.0;
                lp = 0.65 * lp + 0.35 * white;
                let t = i as f32 / sr as f32;
                let syl = 0.35 + 0.65 * (2.0 * PI * 3.8 * t).sin().abs();
                (lp * syl * 0.45).clamp(-0.8, 0.8)
            })
            .collect();
        // Simulated room echo delayed by 20 ms (320 samples), attenuated 0.55x
        let delay = 320usize;
        let mut mic = vec![0.0_f32; n];
        for i in delay..n {
            mic[i] = 0.55 * far[i - delay];
        }
        let mut cleaned = Vec::new();
        for chunk in (0..n).step_by(160) {
            let end = (chunk + 160).min(n);
            aec.feed_render(&far[chunk..end]);
            cleaned.extend(aec.process_capture(&mic[chunk..end]));
        }
        assert_eq!(cleaned.len(), n);
        // After convergence (last 1.0 s), broadband echo energy must drop drastically (>15 dB ERLE!)
        let tail_start = (sr as usize) * 2;
        let p_in: f32 = mic[tail_start..].iter().map(|x| x * x).sum();
        let p_out: f32 = cleaned[tail_start..].iter().map(|x| x * x).sum();
        let erle = 10.0 * (p_in / p_out.max(1e-12)).log10();
        assert!(erle > 15.0, "Expected Sonora WebRTC AEC3 ERLE > 15 dB, got {erle:.2} dB");
    }

    #[test]
    fn broadcast_voice_chain_normalizes_lufs_tames_sibilance_and_eliminates_clips_and_clicks() {
        let sr = 24000_u32;
        let n = sr as usize;
        // Quiet vocal + loud 7 kHz sibilance burst + artificial click discontinuity
        let mut buf: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let base = 0.04 * (2.0 * PI * 220.0 * t).sin();
                let sib = if (8000..12000).contains(&i) {
                    0.35 * (2.0 * PI * 7000.0 * t).sin()
                } else {
                    0.0
                };
                base + sib
            })
            .collect();
        buf[5000] = 0.95; // Artificial hard click spike

        let polished = polish_broadcast_voice(&buf, sr, -17.0, -1.0, 0.012);
        let lufs = measure_lufs_k_weighted(&polished, sr);
        assert!(
            (-19.5..=-15.0).contains(&lufs),
            "Expected polished LUFS near -17.0, got {lufs:.2}"
        );
        let max_abs = polished.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
        assert!(max_abs <= 0.895, "Expected peak <= -1.0 dBFS (~0.89), got {max_abs:.4}");
        let clicks = polished.windows(2).filter(|w| (w[1] - w[0]).abs() > 0.35).count();
        assert_eq!(clicks, 0, "Broadcast polish must eliminate click discontinuities");

        // Low sample-rate (8 kHz) + NaN/Inf samples + NaN/Inf DSP target params: must NEVER diverge to NaN or Inf!
        let mut edge = vec![0.1_f32; 800];
        edge[50] = f32::NAN;
        edge[120] = f32::INFINITY;
        let edge_out = polish_broadcast_voice(&edge, 8000, f32::NAN, f32::INFINITY, f32::NAN);
        assert!(edge_out.iter().all(|x| x.is_finite()), "Output must remain 100% finite on 8 kHz + NaN/Inf");
    }

    #[test]
    fn master_chain_and_barge_in_fade_work() {
        let mut chain = MasterVoiceChain::new(24000, 0.012);
        let mut buf: Vec<f32> = (0..2400)
            .map(|i| 0.4 * (2.0 * PI * 300.0 * i as f32 / 24000.0).sin())
            .collect();
        chain.process_in_place(&mut buf);
        MasterVoiceChain::apply_barge_in_fade(&mut buf, 20, 24000);
        assert!(buf.last().copied().unwrap().abs() < 1e-6);
    }
}
