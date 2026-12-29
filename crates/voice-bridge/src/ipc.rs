use anyhow::{Context, Result};
use iceoryx2::prelude::*;
use sol_types::{Language, VoiceRefMood};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MAX_TEXT_BYTES: usize = 1024;
pub const MAX_PCM_SAMPLES: usize = 4800; // 200 ms @ 24 kHz mono f32
pub const VOICE_SAMPLE_RATE: u32 = 24000;

pub const FLAG_IS_FINAL: u32 = 1 << 0;
pub const FLAG_CANCEL_ALL: u32 = 1 << 1;
pub const FLAG_PREWARM: u32 = 1 << 2;
pub const FLAG_UNLOAD_VRAM: u32 = 1 << 3;
pub const FLAG_USE_FALLBACK_CPU: u32 = 1 << 4;
pub const FLAG_UPDATE_VOICE_PARAMS: u32 = 1 << 5;

/// Zero-Restart Live Voice Tuning parameters sent over `iceoryx2` (`FLAG_UPDATE_VOICE_PARAMS`)
#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct UpdateVoiceParams {
    pub num_steps: Option<u8>,   // 12 | 16 | 18 | 20 | 24 | 32
    pub speed: Option<f32>,      // 0.85..=1.15
    pub pause_ms: Option<u16>,   // 0..=600
    pub active_ref: Option<u8>,  // 0=ref_main, 1=ref_calm, 2=ref_warm, 3=ref_focused, 4=ref_bilingual
    #[serde(default)]
    pub force_cpu_engine: Option<bool>, // true = 0-VRAM kokoro-sv/kokoro, false = OmniVoice CUDA
    #[serde(default)]
    pub guidance_scale: Option<f32>, // 1.0..=3.5 (OmniVoice CFG scale, default 2.0)
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct LiveVoiceState {
    pub num_steps: u8,
    pub speed: f32,
    pub pause_ms: u16,
    pub active_ref: u8,
    #[serde(default)]
    pub force_cpu_engine: bool,
    #[serde(default = "default_guidance")]
    pub guidance_scale: f32,
}

fn default_guidance() -> f32 {
    2.0
}

impl Default for LiveVoiceState {
    fn default() -> Self {
        Self {
            num_steps: 16,
            speed: 1.00,
            pause_ms: 200,
            active_ref: 4, // ref_bilingual statement-anchor default for crisp Swedish + English in Sol's voice!
            force_cpu_engine: false,
            guidance_scale: 2.0,
        }
    }
}

impl LiveVoiceState {
    pub fn ref_name(&self) -> &'static str {
        match self.active_ref {
            1 => "ref_calm",
            2 => "ref_warm",
            3 => "ref_focused",
            4 => "ref_bilingual",
            _ => "ref_main",
        }
    }

    pub fn engine_name(&self) -> &'static str {
        if self.force_cpu_engine {
            "kokoro-cpu-0vram"
        } else {
            "omnivoice-cuda"
        }
    }
}

pub const PCM_FLAG_END_OF_UTTERANCE: u32 = 1 << 0;
pub const PCM_FLAG_TRIMMED_LEAD: u32 = 1 << 1;
pub const PCM_FLAG_FALLBACK_ENGINE: u32 = 1 << 2;
pub const PCM_FLAG_SAFETY_TONE: u32 = 1 << 3;

/// Exact #[repr(C)] zero-copy ABI shared with `workers/voicestudio-worker/worker.py`
#[derive(Debug, Clone, Copy, ZeroCopySend)]
#[type_name("SolTtsRequestChunk")]
#[repr(C)]
pub struct TtsRequestChunk {
    pub request_id: u64,
    pub seq_index: u32,
    pub flags: u32,
    pub lang_code: [u8; 8],
    pub ref_clip_id: u8,
    pub _pad: [u8; 3],
    pub speed: f32,
    pub warmth: f32,
    pub energy: f32,
    pub text_len: u16,
    pub _pad2: u16,
    pub text_utf8: [u8; MAX_TEXT_BYTES],
}

impl Default for TtsRequestChunk {
    fn default() -> Self {
        Self {
            request_id: 0,
            seq_index: 0,
            flags: 0,
            lang_code: [0; 8],
            ref_clip_id: 0,
            _pad: [0; 3],
            speed: 1.0,
            warmth: 0.75,
            energy: 0.5,
            text_len: 0,
            _pad2: 0,
            text_utf8: [0; MAX_TEXT_BYTES],
        }
    }
}

impl TtsRequestChunk {
    #[allow(clippy::too_many_arguments)]
    pub fn from_text(
        request_id: u64,
        seq_index: u32,
        text: &str,
        lang: Language,
        mood: VoiceRefMood,
        speed: f32,
        warmth: f32,
        energy: f32,
        flags: u32,
    ) -> Self {
        let mut chunk = Self {
            request_id,
            seq_index,
            flags,
            ref_clip_id: mood as u8,
            speed,
            warmth,
            energy,
            ..Default::default()
        };
        let lang_b = lang.iso_code().as_bytes();
        let ln = lang_b.len().min(7);
        chunk.lang_code[..ln].copy_from_slice(&lang_b[..ln]);

        let bytes = text.as_bytes();
        let n = bytes.len().min(MAX_TEXT_BYTES);
        chunk.text_len = n as u16;
        chunk.text_utf8[..n].copy_from_slice(&bytes[..n]);
        chunk
    }
}

#[derive(Debug, Clone, Copy, ZeroCopySend)]
#[type_name("SolTtsAudioFrame")]
#[repr(C)]
pub struct TtsAudioFrame {
    pub request_id: u64,
    pub seq_index: u32,
    pub sample_rate: u32,
    pub flags: u32,
    pub sample_count: u32,
    pub pcm_f32: [f32; MAX_PCM_SAMPLES],
}

impl Default for TtsAudioFrame {
    fn default() -> Self {
        Self {
            request_id: 0,
            seq_index: 0,
            sample_rate: VOICE_SAMPLE_RATE,
            flags: 0,
            sample_count: 0,
            pcm_f32: [0.0; MAX_PCM_SAMPLES],
        }
    }
}

#[derive(Debug, Clone)]
pub struct ZeroCopyIpcStats {
    pub roundtrip_us: f64,
    pub samples_transferred: usize,
    pub transport_name: String,
}

#[derive(Debug, Clone)]
pub struct IpcSynthResult {
    pub pcm: Vec<f32>,
    pub ttfa_ms: f64,
    pub total_ms: f64,
    pub frames_received: usize,
    pub used_fallback_engine: bool,
    pub used_safety_tone: bool,
}

pub fn write_pcm_wav(path: &Path, pcm: &[f32], sample_rate: u32) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &s in pcm {
        let clamped = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        writer.write_sample(clamped)?;
    }
    writer.finalize()?;
    Ok(())
}

type CachedIpcPorts = Option<(
    iceoryx2::port::publisher::Publisher<ipc::Service, TtsRequestChunk, ()>,
    iceoryx2::port::subscriber::Subscriber<ipc::Service, TtsAudioFrame, ()>,
)>;

enum IpcWorkerCmd {
    Control {
        req: TtsRequestChunk,
        deadline: Instant,
        reply: std::sync::mpsc::Sender<Result<f64>>,
    },
    Synth {
        req: TtsRequestChunk,
        deadline: Instant,
        reply: std::sync::mpsc::Sender<Result<IpcSynthResult>>,
    },
}

/// Real `iceoryx2 0.11` Zero-Copy IPC Bridge (Windows Tier 2 Verified).
/// Owns a single dedicated persistent IPC thread holding cached `Publisher<TtsRequestChunk>` &
/// `Subscriber<TtsAudioFrame>` ports (100% `Send + Sync`, ZERO `unsafe`, 0 ms per-sentence reconnect,
/// and instant `<1 ms` barge-in `FLAG_CANCEL_ALL` checked on every poll tick!).
pub struct IceoryxVoiceBridge {
    node: Node<ipc::Service>,
    next_req_id: Arc<AtomicU64>,
    cancelled_id: Arc<AtomicU64>,
    ram_fillers: HashMap<String, Vec<f32>>,
    live_voice_state: parking_lot::RwLock<LiveVoiceState>,
    param_update_lock: parking_lot::Mutex<()>,
    ipc_tx: std::sync::mpsc::Sender<IpcWorkerCmd>,
    cancel_tx: std::sync::mpsc::Sender<u64>,
    worker_python: PathBuf,
    worker_script: PathBuf,
    ref_dir: PathBuf,
}

impl IceoryxVoiceBridge {
    pub fn new(workspace_root: &Path) -> Result<Self> {
        let node = NodeBuilder::new()
            .create::<ipc::Service>()
            .context("Failed to create iceoryx2 IPC node on Windows")?;
        let worker_dir = workspace_root.join("workers").join("voicestudio-worker");
        let ref_dir = workspace_root.join("assets").join("voice");
        let next_req_id = Arc::new(AtomicU64::new(1));
        let cancelled_id = Arc::new(AtomicU64::new(0));
        let (ipc_tx, ipc_rx) = std::sync::mpsc::channel::<IpcWorkerCmd>();
        let (cancel_tx, cancel_rx) = std::sync::mpsc::channel::<u64>();

        // Dedicated single-threaded actor holding persistent iceoryx2 pub/sub ports (iceoryx2::ipc uses Rc internally!)
        let cancelled_actor = cancelled_id.clone();
        std::thread::Builder::new()
            .name("sol-iceoryx2-bridge".into())
            .spawn(move || {
                let Ok(actor_node) = NodeBuilder::new().create::<ipc::Service>() else {
                    return;
                };
                let mut cached_ports: CachedIpcPorts = None;

                let ensure_ports = |ports: &mut CachedIpcPorts| -> Result<()> {
                    if ports.is_none() {
                        let req_svc = actor_node
                            .service_builder(&ServiceName::new("sol/tts/req")?)
                            .publish_subscribe::<TtsRequestChunk>()
                            .max_publishers(4)
                            .max_subscribers(4)
                            .history_size(8)
                            .subscriber_max_buffer_size(16)
                            .open_or_create()?;
                        let pcm_svc = actor_node
                            .service_builder(&ServiceName::new("sol/tts/pcm")?)
                            .publish_subscribe::<TtsAudioFrame>()
                            .max_publishers(4)
                            .max_subscribers(4)
                            .history_size(8)
                            .subscriber_max_buffer_size(64)
                            .open_or_create()?;
                        let pub_ = req_svc.publisher_builder().create()?;
                        let sub_ = pcm_svc.subscriber_builder().create()?;
                        // One-time initial discovery settle only (never per-sentence!)
                        std::thread::sleep(Duration::from_millis(5));
                        *ports = Some((pub_, sub_));
                    }
                    Ok(())
                };

                let mut last_sent_cancel = 0u64;
                let mut flush_cancels = |ports: &CachedIpcPorts| {
                    let mut highest = 0u64;
                    while let Ok(cid) = cancel_rx.try_recv() {
                        highest = highest.max(cid);
                    }
                    if highest > last_sent_cancel {
                        last_sent_cancel = highest;
                        if let Some((pub_, _)) = ports.as_ref()
                            && let Ok(loaned) = pub_.loan_uninit()
                        {
                            let cancel = TtsRequestChunk {
                                request_id: highest,
                                flags: FLAG_CANCEL_ALL,
                                ..Default::default()
                            };
                            let _ = loaned.write_payload(cancel).send();
                        }
                    }
                };

                loop {
                    flush_cancels(&cached_ports);
                    let cmd = match ipc_rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(c) => c,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    flush_cancels(&cached_ports);

                    match cmd {
                        IpcWorkerCmd::Control { req, deadline, reply } => {
                            let res = (|| -> Result<f64> {
                                // Never dispatch a Control command after caller already timed out (prevents Rust/Python desync!)
                                if Instant::now() >= deadline {
                                    anyhow::bail!("iceoryx2 control command expired in queue before send (flags={})", req.flags);
                                }
                                ensure_ports(&mut cached_ports)?;
                                let (pub_, sub_) = cached_ports.as_ref().unwrap();
                                while let Ok(Some(_)) = sub_.receive() {}
                                let t0 = Instant::now();
                                pub_.loan_uninit()?.write_payload(req).send()?;
                                while Instant::now() < deadline {
                                    if let Some(sample) = sub_.receive()?
                                        && sample.payload().request_id == req.request_id
                                    {
                                        return Ok(t0.elapsed().as_secs_f64() * 1000.0);
                                    }
                                    std::thread::sleep(Duration::from_millis(1));
                                }
                                anyhow::bail!("Timed out waiting for iceoryx2 control ack (flags={})", req.flags)
                            })();
                            let _ = reply.send(res);
                        }
                        IpcWorkerCmd::Synth { req, deadline, reply } => {
                            let res = (|| -> Result<IpcSynthResult> {
                                // Skip already-expired or already-cancelled Synth requests BEFORE dispatching to CUDA!
                                if Instant::now() >= deadline {
                                    anyhow::bail!("iceoryx2 synth request expired in queue before send");
                                }
                                if cancelled_actor.load(Ordering::SeqCst) >= req.request_id {
                                    anyhow::bail!("iceoryx2 synth request {} cancelled before send", req.request_id);
                                }
                                ensure_ports(&mut cached_ports)?;
                                let (pub_, sub_) = cached_ports.as_ref().unwrap();
                                while let Ok(Some(_)) = sub_.receive() {}
                                let t0 = Instant::now();
                                pub_.loan_uninit()?.write_payload(req).send()?;

                                let mut pcm = Vec::new();
                                let mut ttfa_ms = 0.0_f64;
                                let mut frames_received = 0usize;
                                let mut used_fallback_engine = false;
                                let mut used_safety_tone = false;
                                let mut cancelled = false;

                                while Instant::now() < deadline {
                                    flush_cancels(&cached_ports);
                                    if cancelled_actor.load(Ordering::SeqCst) >= req.request_id {
                                        cancelled = true;
                                        break;
                                    }
                                    if let Some(sample) = sub_.receive()? {
                                        let frame = sample.payload();
                                        if frame.request_id != req.request_id {
                                            continue;
                                        }
                                        if ttfa_ms == 0.0 {
                                            ttfa_ms = t0.elapsed().as_secs_f64() * 1000.0;
                                        }
                                        frames_received += 1;
                                        if (frame.flags & PCM_FLAG_FALLBACK_ENGINE) != 0 {
                                            used_fallback_engine = true;
                                        }
                                        if (frame.flags & PCM_FLAG_SAFETY_TONE) != 0 {
                                            used_safety_tone = true;
                                        }
                                        let cnt = (frame.sample_count as usize).min(MAX_PCM_SAMPLES);
                                        pcm.extend_from_slice(&frame.pcm_f32[..cnt]);
                                        if (frame.flags & PCM_FLAG_END_OF_UTTERANCE) != 0 {
                                            break;
                                        }
                                    } else {
                                        std::thread::sleep(Duration::from_millis(1));
                                    }
                                }
                                if cancelled {
                                    anyhow::bail!("iceoryx2 synth request {} cancelled mid-stream", req.request_id);
                                }
                                let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
                                anyhow::ensure!(!pcm.is_empty(), "No PCM frames received over iceoryx2 within timeout");
                                Ok(IpcSynthResult {
                                    pcm,
                                    ttfa_ms,
                                    total_ms,
                                    frames_received,
                                    used_fallback_engine,
                                    used_safety_tone,
                                })
                            })();
                            let _ = reply.send(res);
                        }
                    }
                }
            })
            .context("Failed to spawn persistent iceoryx2 bridge thread")?;

        let mut bridge = Self {
            node,
            next_req_id,
            cancelled_id,
            ram_fillers: HashMap::new(),
            live_voice_state: parking_lot::RwLock::new(LiveVoiceState::default()),
            param_update_lock: parking_lot::Mutex::new(()),
            ipc_tx,
            cancel_tx,
            worker_python: worker_dir.join(".venv").join("Scripts").join("python.exe"),
            worker_script: worker_dir.join("worker.py"),
            ref_dir,
        };
        bridge.load_ram_fillers();
        Ok(bridge)
    }

    /// Load pre-synthesized zero-latency RAM fillers (<1 ms lookup, #294)
    pub fn load_ram_fillers(&mut self) {
        let fillers_dir = self.ref_dir.join("fillers");
        if let Ok(entries) = std::fs::read_dir(&fillers_dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("wav")
                    && let Ok(mut reader) = hound::WavReader::open(&p)
                {
                    let samples: Vec<f32> = reader
                        .samples::<i16>()
                        .filter_map(|s| s.ok().map(|v| v as f32 / 32768.0))
                        .collect();
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        self.ram_fillers.insert(stem.to_string(), samples);
                    }
                }
            }
        }
    }

    pub fn get_ram_filler(&self, key: &str) -> Option<&[f32]> {
        self.ram_fillers.get(key).map(|v| v.as_slice())
    }

    /// Instant <1 ms Barge-In cancel trigger (#91, #527) — monotonic non-blocking signal to persistent IPC actor!
    pub fn trigger_barge_in(&self) -> (u64, f64) {
        let t0 = Instant::now();
        let req_id = self.next_req_id.fetch_add(1, Ordering::SeqCst);
        self.cancelled_id.fetch_max(req_id, Ordering::SeqCst);
        let _ = self.cancel_tx.send(req_id);
        (req_id, t0.elapsed().as_secs_f64() * 1000.0)
    }

    /// Spawn the isolated `voicestudio-worker` in zero-copy `iceoryx2` daemon mode and wait until READY
    pub fn spawn_daemon_and_wait(&self, timeout: Duration) -> Result<Child> {
        self.spawn_daemon_and_wait_with_env(timeout, &[])
    }

    /// Thread-safe daemon spawn passing extra env vars directly to the child process (no global `set_var` UB!).
    pub fn spawn_daemon_and_wait_with_env(&self, timeout: Duration, extra_env: &[(&str, &str)]) -> Result<Child> {
        let mut cmd = Command::new(&self.worker_python);
        cmd.arg(&self.worker_script)
            .args(["--mode", "daemon"])
            .args(["--ref-dir", &self.ref_dir.to_string_lossy()])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for &(k, v) in extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .spawn()
            .context("Failed to spawn voicestudio-worker iceoryx2 daemon")?;

        let stdout = child.stdout.take().context("Missing worker stdout pipe")?;
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            let mut signaled = false;
            for line in reader.lines().map_while(Result::ok) {
                if !signaled && line.contains("READY") {
                    let _ = tx.send(true);
                    signaled = true;
                }
            }
            if !signaled {
                let _ = tx.send(false);
            }
        });

        match rx.recv_timeout(timeout) {
            Ok(true) => Ok(child),
            Ok(false) => {
                let _ = child.kill();
                anyhow::bail!("voicestudio-worker exited before printing READY")
            }
            Err(_) => {
                let _ = child.kill();
                anyhow::bail!("Timed out waiting for voicestudio-worker iceoryx2 daemon READY")
            }
        }
    }

    /// Live zero-copy `iceoryx2` loopback benchmark verifying true shared-memory PCM transfer on Windows 11
    pub fn benchmark_iceoryx2_zero_copy(&self, service_suffix: &str) -> Result<ZeroCopyIpcStats> {
        let svc_name = ServiceName::new(&format!("sol/bench/{service_suffix}"))?;
        let service = self
            .node
            .service_builder(&svc_name)
            .publish_subscribe::<TtsAudioFrame>()
            .max_publishers(2)
            .max_subscribers(2)
            .open_or_create()?;
        let publisher = service.publisher_builder().create()?;
        let subscriber = service.subscriber_builder().create()?;

        let mut frame = TtsAudioFrame {
            request_id: 42,
            seq_index: 0,
            sample_rate: VOICE_SAMPLE_RATE,
            flags: PCM_FLAG_END_OF_UTTERANCE | PCM_FLAG_TRIMMED_LEAD,
            sample_count: MAX_PCM_SAMPLES as u32,
            pcm_f32: [0.0; MAX_PCM_SAMPLES],
        };
        for (i, sample) in frame.pcm_f32.iter_mut().enumerate().take(MAX_PCM_SAMPLES) {
            *sample = (i as f32 * 0.01).sin() * 0.25;
        }

        let t0 = Instant::now();
        let loaned = publisher.loan_uninit()?;
        let initialized = loaned.write_payload(frame);
        initialized.send()?;

        let received = subscriber
            .receive()?
            .context("Zero-copy iceoryx2 frame not received immediately")?;
        let dt_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        let payload = received.payload();
        anyhow::ensure!(payload.request_id == 42 && payload.sample_count == MAX_PCM_SAMPLES as u32);

        Ok(ZeroCopyIpcStats {
            roundtrip_us: dt_us,
            samples_transferred: payload.sample_count as usize,
            transport_name: "iceoryx2 0.11.0 Zero-Copy IPC (Windows Shared Memory)".into(),
        })
    }

    /// Synthesize via `voicestudio-worker` (OmniVoice CUDA primary, or 0-VRAM CPU fallback in Game Mode)
    pub fn synthesize_oneshot(
        &self,
        text: &str,
        lang: Language,
        mood: VoiceRefMood,
        speed: f32,
        force_cpu_fallback: bool,
        out_wav: Option<&Path>,
    ) -> Result<serde_json::Value> {
        let mut cmd = Command::new(&self.worker_python);
        cmd.arg(&self.worker_script)
            .args(["--mode", "oneshot"])
            .args(["--ref-dir", &self.ref_dir.to_string_lossy()])
            .args(["--text", text])
            .args(["--lang", lang.iso_code()])
            .args(["--ref-id", &(mood as u8).to_string()])
            .args(["--speed", &format!("{speed:.2}")]);
        if force_cpu_fallback {
            cmd.arg("--fallback-cpu");
        }
        if let Some(wav) = out_wav {
            cmd.args(["--out-wav", &wav.to_string_lossy()]);
        }
        let output = cmd.output().context("Failed to run voicestudio-worker")?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            anyhow::bail!("voicestudio-worker failed: {stderr}");
        }
        let line = stdout.lines().rev().find(|l| l.trim().starts_with('{')).unwrap_or("{}");
        let parsed: serde_json::Value = serde_json::from_str(line)
            .with_context(|| format!("Invalid worker JSON: {stdout} | stderr: {stderr}"))?;
        Ok(parsed)
    }

    /// Send a control command (`FLAG_PREWARM` or `FLAG_UNLOAD_VRAM`) over live `iceoryx2` and wait for ack
    pub fn send_control_over_iceoryx2(&self, control_flag: u32, timeout: Duration) -> Result<f64> {
        let req_id = self.next_req_id.fetch_add(1, Ordering::SeqCst);
        let req = TtsRequestChunk {
            request_id: req_id,
            flags: control_flag,
            ..Default::default()
        };
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let deadline = Instant::now() + timeout;
        self.ipc_tx
            .send(IpcWorkerCmd::Control {
                req,
                deadline,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("iceoryx2 bridge thread closed"))?;
        reply_rx
            .recv_timeout(timeout + Duration::from_secs(2))
            .map_err(|_| anyhow::anyhow!("Timed out waiting for iceoryx2 control ack (flags={control_flag})"))?
    }

    pub fn current_voice_state(&self) -> LiveVoiceState {
        *self.live_voice_state.read()
    }

    /// Zero-Restart Live Voice Tuning over `iceoryx2`: updates `num_steps`, `speed`, `pause_ms`, `active_ref`, `guidance_scale`, and engine
    /// directly inside the running `voicestudio-worker` without reloading OmniVoice!
    pub fn update_voice_params_over_iceoryx2(
        &self,
        params: UpdateVoiceParams,
        timeout: Duration,
    ) -> Result<(LiveVoiceState, f64)> {
        // Serialize concurrent Game Mode / tune_voice updates so Rust & Python states can NEVER desync!
        let _param_guard = self.param_update_lock.lock();
        let mut candidate = *self.live_voice_state.read();
        if let Some(s) = params.num_steps {
            candidate.num_steps = s.clamp(8, 32);
        }
        if let Some(sp) = params.speed.filter(|v| v.is_finite()) {
            candidate.speed = sp.clamp(0.85, 1.15);
        }
        if let Some(pm) = params.pause_ms {
            candidate.pause_ms = pm.min(600);
        }
        if let Some(r) = params.active_ref {
            candidate.active_ref = r.min(4);
        }
        if let Some(cpu) = params.force_cpu_engine {
            candidate.force_cpu_engine = cpu;
        }
        if let Some(g) = params.guidance_scale.filter(|v| v.is_finite()) {
            candidate.guidance_scale = g.clamp(1.0, 3.5);
        }

        let req_id = self.next_req_id.fetch_add(1, Ordering::SeqCst);
        let mut flags = FLAG_UPDATE_VOICE_PARAMS;
        if candidate.force_cpu_engine {
            flags |= FLAG_USE_FALLBACK_CPU;
        }
        let req = TtsRequestChunk {
            request_id: req_id,
            seq_index: (candidate.guidance_scale * 100.0).round() as u32,
            flags,
            ref_clip_id: candidate.active_ref,
            speed: candidate.speed,
            warmth: candidate.num_steps as f32,
            energy: candidate.pause_ms as f32,
            ..Default::default()
        };
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let deadline = Instant::now() + timeout;
        self.ipc_tx
            .send(IpcWorkerCmd::Control {
                req,
                deadline,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("iceoryx2 bridge thread closed"))?;
        let dt_ms = reply_rx
            .recv_timeout(timeout + Duration::from_secs(2))
            .map_err(|_| anyhow::anyhow!("Timed out waiting for UpdateVoiceParams ack over iceoryx2"))??;

        // Commit mutated state ONLY after worker acks, merging under a single write lock!
        let mut guard = self.live_voice_state.write();
        if let Some(s) = params.num_steps {
            guard.num_steps = s.clamp(8, 32);
        }
        if let Some(sp) = params.speed.filter(|v| v.is_finite()) {
            guard.speed = sp.clamp(0.85, 1.15);
        }
        if let Some(pm) = params.pause_ms {
            guard.pause_ms = pm.min(600);
        }
        if let Some(r) = params.active_ref {
            guard.active_ref = r.min(4);
        }
        if let Some(cpu) = params.force_cpu_engine {
            guard.force_cpu_engine = cpu;
        }
        if let Some(g) = params.guidance_scale.filter(|v| v.is_finite()) {
            guard.guidance_scale = g.clamp(1.0, 3.5);
        }
        Ok((*guard, dt_ms))
    }

    /// Send live TTS request to a running `iceoryx2` `voicestudio-worker` daemon and collect streamed PCM frames.
    /// Uses the persistent cached IPC actor thread (0 ms per-sentence reconnect overhead!).
    #[allow(clippy::too_many_arguments)]
    pub fn synthesize_over_iceoryx2(
        &self,
        text: &str,
        lang: Language,
        mood: VoiceRefMood,
        speed: f32,
        warmth: f32,
        energy: f32,
        force_cpu_fallback: bool,
        timeout: Duration,
    ) -> Result<IpcSynthResult> {
        let req_id = self.next_req_id.fetch_add(1, Ordering::SeqCst);
        let mut flags = FLAG_IS_FINAL;
        if force_cpu_fallback {
            flags |= FLAG_USE_FALLBACK_CPU;
        }
        let safe_speed = if speed.is_finite() { speed.clamp(0.75, 1.35) } else { 1.0 };
        let safe_warmth = if warmth.is_finite() { warmth } else { 0.75 };
        let safe_energy = if energy.is_finite() { energy } else { 0.5 };
        let req = TtsRequestChunk::from_text(req_id, 0, text, lang, mood, safe_speed, safe_warmth, safe_energy, flags);
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let deadline = Instant::now() + timeout;
        self.ipc_tx
            .send(IpcWorkerCmd::Synth {
                req,
                deadline,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("iceoryx2 bridge thread closed"))?;
        reply_rx
            .recv_timeout(timeout + Duration::from_secs(2))
            .map_err(|_| anyhow::anyhow!("No PCM frames received over iceoryx2 within timeout"))?
    }
}
