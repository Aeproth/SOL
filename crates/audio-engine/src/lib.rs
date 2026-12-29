pub mod dsp;
pub mod ducking;
pub mod micro_sounds;
pub mod wasapi_router;

pub use dsp::*;
pub use ducking::*;
pub use micro_sounds::*;
pub use wasapi_router::*;

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const MAX_FAR_END_CAP: usize = 96_000;

static SPEAKER_ACTIVE: AtomicBool = AtomicBool::new(false);
static GLOBAL_AUDIO_STOP: AtomicBool = AtomicBool::new(false);
static FAR_END_SR: AtomicU32 = AtomicU32::new(48000);
static FAR_END_RING: OnceLock<parking_lot::Mutex<VecDeque<f32>>> = OnceLock::new();
static BROADCAST_DSP_CFG: OnceLock<parking_lot::RwLock<BroadcastDspSettings>> = OnceLock::new();

#[derive(Debug, Clone, Copy)]
pub struct BroadcastDspSettings {
    pub enabled: bool,
    pub target_lufs: f32,
    pub true_peak_ceiling_db: f32,
    pub room_reverb_mix: f32,
    pub barge_in_fade_ms: u32,
}

impl Default for BroadcastDspSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            target_lufs: -17.0,
            true_peak_ceiling_db: -1.0,
            room_reverb_mix: 0.012,
            barge_in_fade_ms: 20,
        }
    }
}

fn broadcast_dsp_cfg() -> &'static parking_lot::RwLock<BroadcastDspSettings> {
    BROADCAST_DSP_CFG.get_or_init(|| parking_lot::RwLock::new(BroadcastDspSettings::default()))
}

fn clamp_finite_f32(v: f32, fallback: f32, lo: f32, hi: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { fallback }
}

/// Applies runtime `sol.toml` Broadcast Voice Polish & barge-in fade settings to all speaker playback.
/// Rejects non-finite (`NaN`/`Inf`) TOML values so malformed hot-patches can NEVER poison audio!
pub fn configure_broadcast_dsp(settings: BroadcastDspSettings) {
    let def = BroadcastDspSettings::default();
    *broadcast_dsp_cfg().write() = BroadcastDspSettings {
        enabled: settings.enabled,
        target_lufs: clamp_finite_f32(settings.target_lufs, def.target_lufs, -24.0, -12.0),
        true_peak_ceiling_db: clamp_finite_f32(settings.true_peak_ceiling_db, def.true_peak_ceiling_db, -6.0, -0.5),
        room_reverb_mix: clamp_finite_f32(settings.room_reverb_mix, def.room_reverb_mix, 0.0, 0.04),
        barge_in_fade_ms: settings.barge_in_fade_ms.clamp(10, 120),
    };
}

fn far_end_ring() -> &'static parking_lot::Mutex<VecDeque<f32>> {
    FAR_END_RING.get_or_init(|| parking_lot::Mutex::new(VecDeque::with_capacity(MAX_FAR_END_CAP)))
}

/// Non-blocking tap called by the WASAPI playback callback to feed SOL's own outgoing speaker audio
/// into the live `SonoraAec3` render reference path (zero RT heap reallocation, never blocks!).
pub fn push_far_end_samples(samples: &[f32], sample_rate: u32) {
    if samples.is_empty() {
        return;
    }
    FAR_END_SR.store(sample_rate, Ordering::Relaxed);
    if let Some(mut q) = far_end_ring().try_lock() {
        let cap = (sample_rate as usize).min(MAX_FAR_END_CAP);
        let take = samples.len().min(cap);
        let src = &samples[samples.len() - take..];
        // Drop excess BEFORE pushing so VecDeque NEVER reallocates on the real-time audio thread!
        let overflow = (q.len() + src.len()).saturating_sub(cap);
        for _ in 0..overflow {
            q.pop_front();
        }
        for &s in src {
            q.push_back(s);
        }
    }
}

/// Drains currently queued outgoing speaker samples & their sample rate for WebRTC AEC3 render feeding.
pub fn drain_far_end_samples() -> (Vec<f32>, u32) {
    let sr = FAR_END_SR.load(Ordering::Relaxed);
    let mut q = far_end_ring().lock();
    let out: Vec<f32> = q.drain(..).collect();
    (out, sr)
}

/// Result of a tracked TTS playback call — reports exact spoken fraction so `[avbruten här]`
/// can truncate assistant conversation history accurately on barge-in!
#[derive(Debug, Clone, Copy)]
pub struct PlaybackOutcome {
    pub played_fraction: f32,
    pub interrupted: bool,
    pub played_ms: u64,
}

/// True while Sol is actively playing TTS audio through speakers (used by Echo Gate / AEC).
pub fn is_speaker_playing() -> bool {
    SPEAKER_ACTIVE.load(Ordering::Acquire)
}

/// Immediately halts any active speaker playback (<15 ms barge-in / global panic stop).
pub fn request_audio_stop() {
    GLOBAL_AUDIO_STOP.store(true, Ordering::Release);
}

pub fn clear_audio_stop() {
    GLOBAL_AUDIO_STOP.store(false, Ordering::Release);
}

/// Returns true if an audio stop / panic-stop signal is currently latched.
pub fn is_audio_stop_requested() -> bool {
    GLOBAL_AUDIO_STOP.load(Ordering::Acquire)
}

/// Reads any mono/stereo 8/16/24/32-bit PCM or 32-bit float WAV file into mono f32 PCM samples + sample rate.
pub fn read_wav_mono(path: &Path) -> Result<(Vec<f32>, u32)> {
    let mut reader = hound::WavReader::open(path)
        .with_context(|| format!("Failed opening WAV: {}", path.display()))?;
    let spec = reader.spec();
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let scale = (1_i64 << spec.bits_per_sample.saturating_sub(1).clamp(7, 31)) as f32;
            reader
                .samples::<i32>()
                .collect::<std::result::Result<Vec<i32>, _>>()
                .with_context(|| format!("Failed decoding {}-bit PCM WAV: {}", spec.bits_per_sample, path.display()))?
                .into_iter()
                .map(|v| (v as f32 / scale).clamp(-1.0, 1.0))
                .collect()
        }
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<std::result::Result<Vec<f32>, _>>()
            .with_context(|| format!("Failed decoding float WAV: {}", path.display()))?,
    };
    anyhow::ensure!(!raw.is_empty(), "WAV contains 0 samples: {}", path.display());
    let mono = if spec.channels > 1 {
        raw.chunks(spec.channels as usize)
            .map(|f| f.iter().sum::<f32>() / f.len().max(1) as f32)
            .collect()
    } else {
        raw
    };
    Ok((mono, spec.sample_rate))
}

/// Play a short cached WAV earcon (`assets/sounds/{ack_ok,working,done,error}.wav`, 50-80 ms) cleanly.
/// Never clears `GLOBAL_AUDIO_STOP` so a panic-stop earcon can NEVER cancel its own stop flag!
pub fn play_earcon_wav(path: &Path) -> Result<()> {
    if !path.exists() {
        let fallback = synthesize_micro_sound(OrganicSoundKind::ActionDone, 24000);
        let _ = play_pcm_mono_internal(&fallback, 24000, false, false, false)?;
        return Ok(());
    }
    let (samples, sr) = read_wav_mono(path)?;
    let _ = play_pcm_mono_internal(&samples, sr, false, false, false)?;
    Ok(())
}

/// Non-blocking fire-and-forget earcon playback (<1 ms return) for global panic stop & hotkeys.
pub fn play_earcon_nonblocking(path: std::path::PathBuf) {
    std::thread::spawn(move || {
        let _ = play_earcon_wav(&path);
    });
}

/// Concatenates sequential TTS PCM chunks with smooth equal-power cosine crossfade (eliminates clicks/stutters).
pub fn crossfade_concat_pcm(chunks: &[Vec<f32>], crossfade_ms: u32, sample_rate: u32) -> Vec<f32> {
    if chunks.is_empty() {
        return Vec::new();
    }
    if chunks.len() == 1 {
        return chunks[0].clone();
    }
    let fade = ((sample_rate as u64 * crossfade_ms as u64) / 1000) as usize;
    let mut out = chunks[0].clone();
    for next in &chunks[1..] {
        if next.is_empty() {
            continue;
        }
        let overlap = fade.min(out.len() / 3).min(next.len() / 3);
        if overlap > 4 {
            let start = out.len() - overlap;
            for i in 0..overlap {
                let t = i as f32 / overlap as f32;
                let w_out = (0.5 * (1.0 + (std::f32::consts::PI * t).cos())).sqrt();
                let w_in = (0.5 * (1.0 - (std::f32::consts::PI * t).cos())).sqrt();
                out[start + i] = out[start + i] * w_out + next[i] * w_in;
            }
            out.extend_from_slice(&next[overlap..]);
        } else {
            out.extend_from_slice(next);
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_input: bool,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u16,
}

/// Enumerate live Windows WASAPI input & output devices (Hot-Swap aware, #397)
pub fn enumerate_audio_devices() -> Result<Vec<AudioDeviceInfo>> {
    let host = cpal::default_host();
    let default_in = host
        .default_input_device()
        .and_then(|d| d.description().ok().map(|desc| desc.name().to_string()))
        .unwrap_or_default();
    let default_out = host
        .default_output_device()
        .and_then(|d| d.description().ok().map(|desc| desc.name().to_string()))
        .unwrap_or_default();

    let mut out = Vec::new();
    if let Ok(inputs) = host.input_devices() {
        for d in inputs {
            let name = d
                .description()
                .map(|desc| desc.name().to_string())
                .unwrap_or_else(|_| "Unknown Input".to_string());
            let cfg = d.default_input_config().ok();
            out.push(AudioDeviceInfo {
                is_default: !default_in.is_empty() && name == default_in,
                name,
                is_input: true,
                sample_rate: cfg.as_ref().map(|c| c.sample_rate()).unwrap_or(48000),
                channels: cfg.as_ref().map(|c| c.channels()).unwrap_or(1),
            });
        }
    }
    if let Ok(outputs) = host.output_devices() {
        for d in outputs {
            let name = d
                .description()
                .map(|desc| desc.name().to_string())
                .unwrap_or_else(|_| "Unknown Output".to_string());
            let cfg = d.default_output_config().ok();
            out.push(AudioDeviceInfo {
                is_default: !default_out.is_empty() && name == default_out,
                name,
                is_input: false,
                sample_rate: cfg.as_ref().map(|c| c.sample_rate()).unwrap_or(48000),
                channels: cfg.as_ref().map(|c| c.channels()).unwrap_or(2),
            });
        }
    }
    Ok(out)
}

/// Pin the current audio thread to a dedicated CPU core (#474)
pub fn pin_audio_thread(core_index: usize) -> bool {
    if let Some(cores) = core_affinity::get_core_ids()
        && let Some(target) = cores.get(core_index).or_else(|| cores.first())
    {
        return core_affinity::set_for_current(*target);
    }
    false
}

/// Record mono f32 audio from the active default Windows WASAPI microphone (used by `sol enroll-voice`)
pub fn record_microphone_mono(duration_secs: u64) -> Result<(Vec<f32>, u32)> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .context("No default WASAPI input microphone found")?;
    let cfg = device
        .default_input_config()
        .context("Failed to query default microphone config")?;
    let sample_rate = cfg.sample_rate();
    let channels = cfg.channels() as usize;
    let buf: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::with_capacity(
        sample_rate as usize * duration_secs as usize,
    )));
    let buf_clone = buf.clone();

    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            cfg.into(),
            move |data: &[f32], _| {
                if let Ok(mut out) = buf_clone.lock() {
                    for frame in data.chunks(channels.max(1)) {
                        let sum: f32 = frame.iter().copied().sum();
                        out.push(sum / frame.len().max(1) as f32);
                    }
                }
            },
            |err| eprintln!("[audio-engine] Mic stream error: {err}"),
            None,
        )?,
        cpal::SampleFormat::I16 => device.build_input_stream(
            cfg.into(),
            move |data: &[i16], _| {
                if let Ok(mut out) = buf_clone.lock() {
                    for frame in data.chunks(channels.max(1)) {
                        let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
                        out.push(sum / frame.len().max(1) as f32);
                    }
                }
            },
            |err| eprintln!("[audio-engine] Mic stream error: {err}"),
            None,
        )?,
        other => anyhow::bail!("Unsupported microphone sample format: {other:?}"),
    };

    stream.play()?;
    std::thread::sleep(Duration::from_secs(duration_secs));
    drop(stream);

    let samples = buf.lock().map(|g| g.clone()).unwrap_or_default();
    Ok((samples, sample_rate))
}

/// Start a continuous live Windows WASAPI microphone stream returning mono f32 chunks (~20-50 ms each)
pub fn start_mic_stream_mono() -> Result<(cpal::Stream, std::sync::mpsc::Receiver<Vec<f32>>, u32, String)> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .context("No default WASAPI input microphone found")?;
    let dev_name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Default Mic".into());
    let cfg = device
        .default_input_config()
        .context("Failed to query default microphone config")?;
    let sample_rate = cfg.sample_rate();
    let channels = cfg.channels() as usize;
    let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();

    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            cfg.into(),
            move |data: &[f32], _| {
                let mut mono = Vec::with_capacity(data.len() / channels.max(1));
                for frame in data.chunks(channels.max(1)) {
                    let sum: f32 = frame.iter().copied().sum();
                    mono.push(sum / frame.len().max(1) as f32);
                }
                let _ = tx.send(mono);
            },
            |err| eprintln!("[audio-engine] Live mic error: {err}"),
            None,
        )?,
        cpal::SampleFormat::I16 => device.build_input_stream(
            cfg.into(),
            move |data: &[i16], _| {
                let mut mono = Vec::with_capacity(data.len() / channels.max(1));
                for frame in data.chunks(channels.max(1)) {
                    let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
                    mono.push(sum / frame.len().max(1) as f32);
                }
                let _ = tx.send(mono);
            },
            |err| eprintln!("[audio-engine] Live mic error: {err}"),
            None,
        )?,
        other => anyhow::bail!("Unsupported microphone sample format: {other:?}"),
    };
    stream.play()?;
    Ok((stream, rx, sample_rate, dev_name))
}

struct SpeakerGateGuard {
    active: bool,
    room_tail_ms: u64,
}

impl SpeakerGateGuard {
    fn acquire(track: bool) -> Self {
        if track {
            SPEAKER_ACTIVE.store(true, Ordering::Release);
        }
        Self { active: track, room_tail_ms: 0 }
    }
}

impl Drop for SpeakerGateGuard {
    fn drop(&mut self) {
        if self.active {
            if self.room_tail_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.room_tail_ms));
            }
            SPEAKER_ACTIVE.store(false, Ordering::Release);
        }
    }
}

/// Play mono f32 PCM audio directly through the default Windows WASAPI speakers/headphones
/// with Broadcast Voice Polish (-17 LUFS, de-esser, true-peak limiter), live WebRTC AEC3 far-end tap,
/// and click-free 20 ms cosine barge-in fade-out!
pub fn play_pcm_mono(pcm: &[f32], src_sr: u32) -> Result<()> {
    let _ = play_pcm_mono_tracked(pcm, src_sr, true)?;
    Ok(())
}

/// Tracked version of `play_pcm_mono` returning exact `PlaybackOutcome` (`played_fraction` & `interrupted`)
/// for accurate `[avbruten här]` conversation history truncation on barge-in!
pub fn play_pcm_mono_tracked(pcm: &[f32], src_sr: u32, apply_broadcast_polish: bool) -> Result<PlaybackOutcome> {
    play_pcm_mono_internal(pcm, src_sr, true, true, apply_broadcast_polish)
}

fn play_pcm_mono_internal(
    pcm: &[f32],
    src_sr: u32,
    track_speaker_gate: bool,
    respect_stop_flag: bool,
    apply_broadcast_polish: bool,
) -> Result<PlaybackOutcome> {
    if pcm.is_empty() {
        return Ok(PlaybackOutcome {
            played_fraction: 1.0,
            interrupted: false,
            played_ms: 0,
        });
    }
    // Never clear GLOBAL_AUDIO_STOP inside playback! If stop is latched (barge-in or Global Panic Stop),
    // abort immediately so multi-sentence replies and TOCTOU panic stops never leak audio.
    if respect_stop_flag && GLOBAL_AUDIO_STOP.load(Ordering::Acquire) {
        return Ok(PlaybackOutcome {
            played_fraction: 0.0,
            interrupted: true,
            played_ms: 0,
        });
    }
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("No default WASAPI output device found")?;
    let cfg = device
        .default_output_config()
        .context("Failed to query default output config")?;
    let dst_sr = cfg.sample_rate();
    let channels = cfg.channels() as usize;

    // Apply configured pure-Rust Broadcast Voice Polish (75 Hz HPF, split-band De-Esser, LUFS, True-Peak Limiter)
    let dsp_cfg = *broadcast_dsp_cfg().read();
    let source_pcm: std::borrow::Cow<'_, [f32]> = if apply_broadcast_polish && dsp_cfg.enabled {
        std::borrow::Cow::Owned(polish_broadcast_voice(
            pcm,
            src_sr,
            dsp_cfg.target_lufs,
            dsp_cfg.true_peak_ceiling_db,
            dsp_cfg.room_reverb_mix,
        ))
    } else {
        std::borrow::Cow::Borrowed(pcm)
    };

    // Linear resample to device output sample rate
    let resampled: Vec<f32> = if src_sr == dst_sr {
        source_pcm.into_owned()
    } else {
        let ratio = dst_sr as f64 / src_sr.max(1) as f64;
        let out_len = ((source_pcm.len() as f64) * ratio).round() as usize;
        (0..out_len)
            .map(|i| {
                let src_pos = i as f64 / ratio;
                let idx = (src_pos.floor() as usize).min(source_pcm.len() - 1);
                let next = (idx + 1).min(source_pcm.len() - 1);
                let frac = (src_pos - idx as f64) as f32;
                source_pcm[idx] * (1.0 - frac) + source_pcm[next] * frac
            })
            .collect()
    };

    let total_samples = resampled.len().max(1);
    let exact_audio_ms = ((total_samples as u64) * 1000) / dst_sr.max(1) as u64;
    let dur_ms = exact_audio_ms + 250;
    let fade_wait_ms = (dsp_cfg.barge_in_fade_ms as u64) + 30;
    let fade_len = ((dst_sr as usize) * (dsp_cfg.barge_in_fade_ms as usize) / 1000).max(64);

    let data = Arc::new(resampled);
    let pos = Arc::new(AtomicUsize::new(0));
    let fade_prog = Arc::new(AtomicUsize::new(0));
    let fade_done = Arc::new(AtomicBool::new(false));
    let d_clone = data.clone();
    let p_clone = pos.clone();
    let fp_clone = fade_prog.clone();
    let fd_clone = fade_done.clone();

    let mut gate_guard = SpeakerGateGuard::acquire(track_speaker_gate);

    // Pre-allocated scratch vector moved into audio callback for zero-allocation AEC3 far-end tap
    let mut tap_buf = Vec::with_capacity(2048);

    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => device.build_output_stream(
            cfg.into(),
            move |out: &mut [f32], _| {
                let stopping = respect_stop_flag && GLOBAL_AUDIO_STOP.load(Ordering::Acquire);
                let mut idx = p_clone.load(Ordering::Relaxed);
                let mut fprog = fp_clone.load(Ordering::Relaxed);
                tap_buf.clear();

                for frame in out.chunks_mut(channels.max(1)) {
                    let mut s = d_clone.get(idx).copied().unwrap_or(0.0);
                    let mut played_sample = !stopping;
                    if stopping {
                        if fprog < fade_len {
                            let t = std::f32::consts::PI * (fprog as f32) / (fade_len as f32);
                            s *= 0.5 * (1.0 + t.cos());
                            fprog += 1;
                            played_sample = true;
                            if fprog >= fade_len {
                                fd_clone.store(true, Ordering::Release);
                            }
                        } else {
                            s = 0.0;
                            fd_clone.store(true, Ordering::Release);
                        }
                    }
                    for ch in frame.iter_mut() {
                        *ch = s;
                    }
                    if track_speaker_gate {
                        tap_buf.push(s);
                    }
                    if idx < d_clone.len() && played_sample {
                        idx += 1;
                    }
                }
                p_clone.store(idx, Ordering::Relaxed);
                fp_clone.store(fprog, Ordering::Relaxed);
                if track_speaker_gate && !tap_buf.is_empty() {
                    push_far_end_samples(&tap_buf, dst_sr);
                }
            },
            |err| eprintln!("[audio-engine] Speaker playback error: {err}"),
            None,
        )?,
        cpal::SampleFormat::I16 => device.build_output_stream(
            cfg.into(),
            move |out: &mut [i16], _| {
                let stopping = respect_stop_flag && GLOBAL_AUDIO_STOP.load(Ordering::Acquire);
                let mut idx = p_clone.load(Ordering::Relaxed);
                let mut fprog = fp_clone.load(Ordering::Relaxed);
                tap_buf.clear();

                for frame in out.chunks_mut(channels.max(1)) {
                    let mut s = d_clone.get(idx).copied().unwrap_or(0.0);
                    let mut played_sample = !stopping;
                    if stopping {
                        if fprog < fade_len {
                            let t = std::f32::consts::PI * (fprog as f32) / (fade_len as f32);
                            s *= 0.5 * (1.0 + t.cos());
                            fprog += 1;
                            played_sample = true;
                            if fprog >= fade_len {
                                fd_clone.store(true, Ordering::Release);
                            }
                        } else {
                            s = 0.0;
                            fd_clone.store(true, Ordering::Release);
                        }
                    }
                    let q = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                    for ch in frame.iter_mut() {
                        *ch = q;
                    }
                    if track_speaker_gate {
                        tap_buf.push(s);
                    }
                    if idx < d_clone.len() && played_sample {
                        idx += 1;
                    }
                }
                p_clone.store(idx, Ordering::Relaxed);
                fp_clone.store(fprog, Ordering::Relaxed);
                if track_speaker_gate && !tap_buf.is_empty() {
                    push_far_end_samples(&tap_buf, dst_sr);
                }
            },
            |err| eprintln!("[audio-engine] Speaker playback error: {err}"),
            None,
        )?,
        other => anyhow::bail!("Unsupported output sample format: {other:?}"),
    };

    stream.play()?;
    let t0 = std::time::Instant::now();
    let mut stopped_early = false;
    while t0.elapsed() < Duration::from_millis(dur_ms) {
        if pos.load(Ordering::Relaxed) >= total_samples && !stopped_early {
            // Wait until actual hardware playout duration + 30 ms Shared-Mode WASAPI drain finishes (handles up to 250 ms BT/DAC buffers without clipping!)
            let remaining_ms = (exact_audio_ms + 30).saturating_sub(t0.elapsed().as_millis() as u64).min(250);
            let drain_deadline = std::time::Instant::now() + Duration::from_millis(remaining_ms);
            while std::time::Instant::now() < drain_deadline {
                if respect_stop_flag && GLOBAL_AUDIO_STOP.load(Ordering::Acquire) {
                    stopped_early = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            break;
        }
        if respect_stop_flag && GLOBAL_AUDIO_STOP.load(Ordering::Acquire) {
            stopped_early = true;
            // Wait up to barge_in_fade_ms + 30 ms for full cosine fade-out completion + 20 ms WASAPI DAC drain (zero click!)
            let t_stop = std::time::Instant::now();
            while !fade_done.load(Ordering::Acquire) && t_stop.elapsed() < Duration::from_millis(fade_wait_ms) {
                std::thread::sleep(Duration::from_millis(2));
            }
            std::thread::sleep(Duration::from_millis(20));
            break;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    let final_pos = pos.load(Ordering::Relaxed).min(total_samples);
    let played_fraction = (final_pos as f32 / total_samples as f32).clamp(0.0, 1.0);
    let played_ms = ((final_pos as u64) * 1000) / dst_sr.max(1) as u64;
    drop(stream);
    if track_speaker_gate && !stopped_early {
        // Minimal 45 ms room reflection tail (real WebRTC AEC3 handles residual room echo live!)
        gate_guard.room_tail_ms = 45;
    }
    drop(gate_guard);
    Ok(PlaybackOutcome {
        played_fraction,
        interrupted: stopped_early,
        played_ms,
    })
}

/// Gapless continuous streaming PCM output player for Full-Duplex mode (Gemini Live / PersonaPlex):
/// Keeps ONE WASAPI output stream open so consecutive 24 kHz chunks play with zero open/close stutter,
/// feeds WebRTC AEC3 far-end tap live, and supports instant O(1) `.clear()` on barge-in without touching GLOBAL_AUDIO_STOP!
pub struct StreamingPcmPlayer {
    _stream: Option<cpal::Stream>,
    queue: Arc<parking_lot::Mutex<std::collections::VecDeque<f32>>>,
    alive: Arc<AtomicBool>,
    dst_sr: u32,
}

impl StreamingPcmPlayer {
    /// Opens a continuous WASAPI output stream without mutating `GLOBAL_AUDIO_STOP`
    /// (caller clears stop flag atomically once start-vs-stop generation check succeeds).
    pub fn open() -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .context("No default audio output device found for Duplex streaming")?;
        let cfg = device.default_output_config()?;
        let dst_sr = cfg.sample_rate();
        let channels = cfg.channels() as usize;
        let max_cap = dst_sr as usize * 4;
        // Pre-allocate full 4s ring buffer so `push_mono` never reallocates under lock.
        let queue: Arc<parking_lot::Mutex<std::collections::VecDeque<f32>>> =
            Arc::new(parking_lot::Mutex::new(std::collections::VecDeque::with_capacity(max_cap + 1)));
        let alive = Arc::new(AtomicBool::new(true));
        let q_cb = queue.clone();
        let alive_cb = alive.clone();

        let mut tap_f32 = Vec::with_capacity(2048);
        let mut tap_i16 = Vec::with_capacity(2048);
        let hangover_cap = (dst_sr as usize) / 4; // 250 ms echo-tail hangover
        let mut hangover_f32 = 0usize;
        let mut hangover_i16 = 0usize;

        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => device.build_output_stream(
                cfg.into(),
                move |out: &mut [f32], _| {
                    if !alive_cb.load(Ordering::Acquire) || GLOBAL_AUDIO_STOP.load(Ordering::Acquire) {
                        out.fill(0.0);
                        hangover_f32 = 0;
                        SPEAKER_ACTIVE.store(false, Ordering::Release);
                        if let Some(mut q) = q_cb.try_lock() {
                            q.clear();
                        }
                        return;
                    }
                    tap_f32.clear();
                    let mut had_audio = false;
                    if let Some(mut q) = q_cb.try_lock() {
                        for frame in out.chunks_mut(channels.max(1)) {
                            let s = match q.pop_front() {
                                Some(v) => {
                                    had_audio = true;
                                    v.clamp(-1.0, 1.0)
                                }
                                None => 0.0,
                            };
                            for ch in frame.iter_mut() {
                                *ch = s;
                            }
                            tap_f32.push(s);
                        }
                    } else {
                        out.fill(0.0);
                    }
                    if had_audio {
                        hangover_f32 = hangover_cap;
                        SPEAKER_ACTIVE.store(true, Ordering::Release);
                    } else if hangover_f32 > 0 {
                        hangover_f32 = hangover_f32.saturating_sub(out.len() / channels.max(1));
                        SPEAKER_ACTIVE.store(hangover_f32 > 0, Ordering::Release);
                    } else {
                        SPEAKER_ACTIVE.store(false, Ordering::Release);
                    }
                    if (had_audio || hangover_f32 > 0) && !tap_f32.is_empty() {
                        push_far_end_samples(&tap_f32, dst_sr);
                    }
                },
                |err| eprintln!("[audio-engine] Duplex output error: {err}"),
                None,
            )?,
            cpal::SampleFormat::I16 => device.build_output_stream(
                cfg.into(),
                move |out: &mut [i16], _| {
                    if !alive_cb.load(Ordering::Acquire) || GLOBAL_AUDIO_STOP.load(Ordering::Acquire) {
                        out.fill(0);
                        hangover_i16 = 0;
                        SPEAKER_ACTIVE.store(false, Ordering::Release);
                        if let Some(mut q) = q_cb.try_lock() {
                            q.clear();
                        }
                        return;
                    }
                    tap_i16.clear();
                    let mut had_audio = false;
                    if let Some(mut q) = q_cb.try_lock() {
                        for frame in out.chunks_mut(channels.max(1)) {
                            let s = match q.pop_front() {
                                Some(v) => {
                                    had_audio = true;
                                    v.clamp(-1.0, 1.0)
                                }
                                None => 0.0,
                            };
                            let v = (s * 32767.0) as i16;
                            for ch in frame.iter_mut() {
                                *ch = v;
                            }
                            tap_i16.push(s);
                        }
                    } else {
                        out.fill(0);
                    }
                    if had_audio {
                        hangover_i16 = hangover_cap;
                        SPEAKER_ACTIVE.store(true, Ordering::Release);
                    } else if hangover_i16 > 0 {
                        hangover_i16 = hangover_i16.saturating_sub(out.len() / channels.max(1));
                        SPEAKER_ACTIVE.store(hangover_i16 > 0, Ordering::Release);
                    } else {
                        SPEAKER_ACTIVE.store(false, Ordering::Release);
                    }
                    if (had_audio || hangover_i16 > 0) && !tap_i16.is_empty() {
                        push_far_end_samples(&tap_i16, dst_sr);
                    }
                },
                |err| eprintln!("[audio-engine] Duplex output error: {err}"),
                None,
            )?,
            other => anyhow::bail!("Unsupported output sample format: {other:?}"),
        };
        stream.play()?;
        Ok(Self {
            _stream: Some(stream),
            queue,
            alive,
            dst_sr,
        })
    }

    /// Appends mono PCM samples (linearly resampled OUTSIDE lock from `src_sr` -> WASAPI rate), capped at 4s.
    pub fn push_mono(&self, pcm: &[f32], src_sr: u32) {
        if pcm.is_empty() || GLOBAL_AUDIO_STOP.load(Ordering::Acquire) {
            return;
        }
        let max_cap = self.dst_sr as usize * 4;
        if src_sr == self.dst_sr {
            let mut q = self.queue.lock();
            for &s in pcm {
                if q.len() >= max_cap {
                    q.pop_front();
                }
                q.push_back(s);
            }
        } else {
            let out_len = ((pcm.len() as u64 * self.dst_sr as u64) / src_sr.max(1) as u64).max(1) as usize;
            let ratio = (pcm.len().saturating_sub(1)) as f64 / (out_len.saturating_sub(1).max(1)) as f64;
            let mut resampled = Vec::with_capacity(out_len);
            for i in 0..out_len {
                let pos = i as f64 * ratio;
                let idx = (pos as usize).min(pcm.len() - 1);
                let next = (idx + 1).min(pcm.len() - 1);
                let frac = (pos - idx as f64) as f32;
                resampled.push(pcm[idx] * (1.0 - frac) + pcm[next] * frac);
            }
            let mut q = self.queue.lock();
            for s in resampled {
                if q.len() >= max_cap {
                    q.pop_front();
                }
                q.push_back(s);
            }
        }
    }

    pub fn clear(&self) {
        if let Some(mut q) = self.queue.try_lock() {
            q.clear();
        } else {
            self.queue.lock().clear();
        }
        SPEAKER_ACTIVE.store(false, Ordering::Release);
    }
}

impl Drop for StreamingPcmPlayer {
    fn drop(&mut self) {
        // 1. Mark dead FIRST so any in-flight WASAPI callback zeroes hangover & SPEAKER_ACTIVE.
        self.alive.store(false, Ordering::Release);
        self.clear();
        // 2. Drop/join WASAPI RT stream thread BEFORE final SPEAKER_ACTIVE reset!
        self._stream.take();
        SPEAKER_ACTIVE.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod audio_v2_tests {
    use super::*;

    #[test]
    fn crossfade_concat_smoothly_joins_chunks() {
        let a = vec![0.5f32; 2400];
        let b = vec![0.5f32; 2400];
        let joined = crossfade_concat_pcm(&[a, b], 20, 24000);
        assert_eq!(joined.len(), 2400 + 2400 - 480);
        // Equal-power crossfade preserves smooth energy without zero drop or clipping
        assert!(joined.iter().all(|&s| (0.49..=0.72).contains(&s)));
    }

    #[test]
    fn speaker_gate_guard_resets_flag_on_drop() {
        {
            let _g = SpeakerGateGuard::acquire(true);
            assert!(is_speaker_playing());
        }
        assert!(!is_speaker_playing());
    }

    #[test]
    fn latched_audio_stop_aborts_play_pcm_mono_without_clearing_flag() {
        request_audio_stop();
        assert!(is_audio_stop_requested());
        let dummy = vec![0.1f32; 480];
        play_pcm_mono(&dummy, 24000).unwrap();
        assert!(is_audio_stop_requested());
        let _ = play_pcm_mono_internal(&[], 24000, false, false, false);
        assert!(is_audio_stop_requested());
        clear_audio_stop();
    }

    #[test]
    fn read_wav_mono_decodes_24bit_pcm_accurately() {
        let p = std::env::temp_dir().join("sol_test_24bit_pcm.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 24000,
            bits_per_sample: 24,
            sample_format: hound::SampleFormat::Int,
        };
        {
            let mut w = hound::WavWriter::create(&p, spec).unwrap();
            w.write_sample(0_i32).unwrap();
            w.write_sample(4_194_304_i32).unwrap(); // +0.5 in signed 24-bit (2^23 = 8,388,608)
            w.write_sample(-4_194_304_i32).unwrap(); // -0.5
            w.finalize().unwrap();
        }
        let (pcm, sr) = read_wav_mono(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(sr, 24000);
        assert_eq!(pcm.len(), 3);
        assert!((pcm[1] - 0.5).abs() < 1e-4, "Expected +0.5, got {}", pcm[1]);
        assert!((pcm[2] + 0.5).abs() < 1e-4, "Expected -0.5, got {}", pcm[2]);
    }

    #[test]
    fn broadcast_dsp_config_rejects_nan_and_inf() {
        configure_broadcast_dsp(BroadcastDspSettings {
            enabled: true,
            target_lufs: f32::NAN,
            true_peak_ceiling_db: f32::INFINITY,
            room_reverb_mix: f32::NEG_INFINITY,
            barge_in_fade_ms: 20,
        });
        let cfg = *broadcast_dsp_cfg().read();
        assert!(cfg.target_lufs.is_finite());
        assert!(cfg.true_peak_ceiling_db.is_finite());
        assert!(cfg.room_reverb_mix.is_finite());
        // Restore defaults
        configure_broadcast_dsp(BroadcastDspSettings::default());
    }
}
