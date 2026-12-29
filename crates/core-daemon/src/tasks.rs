//! Linger-inspired Meta/AlterEgo Task Delegation, `team.md` Multi-Agent Collaboration,
//! Live Meeting Recorder, Built-in Skills Loader, and Full-Duplex (Gemini Live / PersonaPlex) Worker Bridge.

use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::Utc;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// 1. LINGER META / ALTEREGO BACKGROUND TASK DELEGATION & `team.md`
// ============================================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Running,
    WaitingForApproval,
    Idle,
    Failed,
    Canceled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegatedTask {
    pub id: String,
    pub title: String,
    pub role: String,
    pub brief: String,
    pub status: TaskStatus,
    pub workspace_dir: String,
    pub report_path: String,
    pub last_reply: String,
    pub created_at: String,
    pub updated_at: String,
}

pub struct TaskManager {
    playground_root: PathBuf,
    tasks: RwLock<HashMap<String, DelegatedTask>>,
    cancel_flags: RwLock<HashMap<String, Arc<AtomicBool>>>,
}

impl TaskManager {
    pub fn open(playground_root: impl Into<PathBuf>) -> Result<Self> {
        let playground_root = playground_root.into();
        std::fs::create_dir_all(&playground_root)?;
        Ok(Self {
            playground_root,
            tasks: RwLock::new(HashMap::new()),
            cancel_flags: RwLock::new(HashMap::new()),
        })
    }

    pub fn create_task_record(&self, title: &str, role: &str, brief: &str) -> Result<(DelegatedTask, Arc<AtomicBool>)> {
        let id = format!("task_{}", &Uuid::new_v4().simple().to_string()[..8]);
        let dir = self.playground_root.join(&id);
        std::fs::create_dir_all(&dir)?;
        let brief_path = dir.join("brief.md");
        let report_path = dir.join("report.md");
        let now = Utc::now().format("%Y-%m-%d %H:%M:%S UTC").to_string();
        std::fs::write(
            &brief_path,
            format!("# Task: {title}\nRole: {role}\nCreated: {now}\n\n## Brief\n{brief}\n"),
        )?;

        let rec = DelegatedTask {
            id: id.clone(),
            title: title.trim().to_string(),
            role: role.trim().to_string(),
            brief: brief.trim().to_string(),
            status: TaskStatus::Running,
            workspace_dir: dir.to_string_lossy().to_string(),
            report_path: report_path.to_string_lossy().to_string(),
            last_reply: "Starting AlterEgo...".into(),
            created_at: now.clone(),
            updated_at: now,
        };
        let flag = Arc::new(AtomicBool::new(false));
        self.tasks.write().insert(id.clone(), rec.clone());
        self.cancel_flags.write().insert(id, flag.clone());
        Ok((rec, flag))
    }

    pub fn finish_task(&self, id: &str, status: TaskStatus, reply: &str) {
        let now = Utc::now().format("%Y-%m-%d %H:%M:%S UTC").to_string();
        if let Some(t) = self.tasks.write().get_mut(id) {
            if t.status == TaskStatus::Canceled {
                return;
            }
            t.status = status;
            t.last_reply = reply.to_string();
            t.updated_at = now.clone();
            let _ = std::fs::write(
                &t.report_path,
                format!(
                    "# AlterEgo Report — {}\nStatus: {:?}\nUpdated: {now}\n\n{}\n",
                    t.title, status, reply
                ),
            );
        }
    }

    pub fn cancel_task(&self, id_or_title: &str) -> Option<DelegatedTask> {
        let q = id_or_title.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        let target_id = {
            let g = self.tasks.read();
            g.values()
                .find(|t| t.id.to_lowercase() == q || t.title.to_lowercase().contains(&q))
                .map(|t| t.id.clone())
        }?;
        if let Some(flag) = self.cancel_flags.read().get(&target_id) {
            flag.store(true, Ordering::Release);
        }
        let mut g = self.tasks.write();
        if let Some(t) = g.get_mut(&target_id) {
            t.status = TaskStatus::Canceled;
            t.updated_at = Utc::now().format("%Y-%m-%d %H:%M:%S UTC").to_string();
            return Some(t.clone());
        }
        None
    }

    pub fn list_tasks(&self) -> Vec<DelegatedTask> {
        let mut v: Vec<DelegatedTask> = self.tasks.read().values().cloned().collect();
        v.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        v
    }

    pub fn running_count(&self) -> usize {
        self.tasks
            .read()
            .values()
            .filter(|t| t.status == TaskStatus::Running)
            .count()
    }

    /// Linger `team.md` Multi-Agent Protocol: publishes shared plan with Coordinator, roles, and handoffs.
    pub fn write_team_md(&self, goal: &str, roles: &[(String, String, String)]) -> Result<PathBuf> {
        let path = self.playground_root.join("team.md");
        let now = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let mut md = format!(
            "# team.md — Sol Agent Team Protocol\n_Published: {now}_\n\n## Goal\n{}\n\n## Coordinator\n- **Meta (Sol)** — owns user communication, synthesizes reports, and verifies completion.\n\n## Members & Handoffs\n",
            goal.trim()
        );
        for (idx, (role, brief, handoff)) in roles.iter().enumerate() {
            md.push_str(&format!(
                "### {}. {}\n- **Brief:** {}\n- **Handoff:** {}\n\n",
                idx + 1,
                role.trim(),
                brief.trim(),
                handoff.trim()
            ));
        }
        std::fs::write(&path, md)?;
        Ok(path)
    }
}

// ============================================================================
// 2. LINGER LIVE MEETING RECORDER & QUICK NOTES
// ============================================================================

struct ActiveMeeting {
    title: String,
    started_at: String,
    path: PathBuf,
    lines: Vec<String>,
}

pub struct MeetingRecorder {
    meetings_root: PathBuf,
    active: Mutex<Option<ActiveMeeting>>,
}

impl MeetingRecorder {
    pub fn open(meetings_root: impl Into<PathBuf>) -> Result<Self> {
        let meetings_root = meetings_root.into();
        std::fs::create_dir_all(&meetings_root)?;
        Ok(Self {
            meetings_root,
            active: Mutex::new(None),
        })
    }

    pub fn is_recording(&self) -> bool {
        self.active.lock().is_some()
    }

    pub fn start(&self, title: Option<&str>) -> Result<(String, PathBuf)> {
        let mut g = self.active.lock();
        if let Some(cur) = g.as_ref() {
            return Ok((cur.title.clone(), cur.path.clone()));
        }
        let ts = Utc::now().format("%Y%m%d_%H%M%S").to_string();
        let started_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let clean_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Meeting {ts}"));
        let path = self.meetings_root.join(format!("meeting_{ts}.md"));
        std::fs::write(
            &path,
            format!("# {clean_title}\n_Started: {started_at}_\n\n## Live Transcript\n"),
        )?;
        *g = Some(ActiveMeeting {
            title: clean_title.clone(),
            started_at,
            path: path.clone(),
            lines: Vec::new(),
        });
        Ok((clean_title, path))
    }

    pub fn append_utterance(&self, speaker: &str, text: &str) {
        let clean = text.trim();
        if clean.is_empty() {
            return;
        }
        let mut g = self.active.lock();
        if let Some(m) = g.as_mut() {
            let line = format!("- [{}] **{}:** {}", Utc::now().format("%H:%M:%S"), speaker, clean);
            m.lines.push(line.clone());
            if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&m.path) {
                let _ = writeln!(f, "{line}");
            }
        }
    }

    pub fn current_transcript_tail(&self, max_lines: usize) -> Option<(String, String)> {
        let g = self.active.lock();
        let m = g.as_ref()?;
        let tail: Vec<String> = m.lines.iter().rev().take(max_lines).rev().cloned().collect();
        Some((m.title.clone(), tail.join("\n")))
    }

    pub fn stop(&self) -> Option<(String, PathBuf, String, String)> {
        let m = self.active.lock().take()?;
        let full = m.lines.join("\n");
        Some((m.title, m.path, m.started_at, full))
    }
}

// ============================================================================
// 3. LINGER BUILT-IN SKILLS LOADER (`config/skills/`)
// ============================================================================

pub fn list_available_skills(skills_dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(rd) = std::fs::read_dir(skills_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().is_some_and(|e| e == "md")
                && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
            {
                names.push(stem.to_string());
            }
        }
    }
    names.sort();
    names
}

pub fn load_skill_markdown(skills_dir: &Path, name: &str) -> Result<String> {
    let safe: String = name
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    anyhow::ensure!(!safe.is_empty(), "Ogiltigt skill-namn");
    let path = skills_dir.join(format!("{safe}.md"));
    let body = std::fs::read_to_string(&path)
        .with_context(|| format!("Skill '{safe}' hittades inte i {}", skills_dir.display()))?;
    Ok(body.chars().take(4000).collect())
}

// ============================================================================
// 4. FULL-DUPLEX BRIDGE (`workers/voicestudio-worker/duplex_worker.py`)
//    Supports Gemini Live (`gemini-live-1` / `gemini-live-duplex-1`) + NVIDIA PersonaPlex!
// ============================================================================

#[derive(Debug, Clone)]
pub enum DuplexInboundEvent {
    Ready { backend: String, model: String },
    Transcript { source: String, text: String, is_final: bool },
    Interrupted,
    FunctionCall { call_id: String, name: String, arguments: serde_json::Value },
    Status(String),
    Error(String),
    Disconnected(String),
}

struct ManagedChild(Child);

impl Drop for ManagedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct DuplexBridge {
    root: PathBuf,
    // `start_lock` serializes concurrent `start_session()` calls without blocking `stop()`.
    // `state_lock` guards ONLY nanosecond install/teardown handoffs (never held across blocking I/O).
    start_lock: Mutex<()>,
    state_lock: Mutex<()>,
    // Keep `child` and `stdin` behind SEPARATE mutexes so `stop()` kills `child`
    // immediately without ever deadlocking behind a stalled `stdin.write_all`!
    child: Mutex<Option<ManagedChild>>,
    stdin: Mutex<Option<ChildStdin>>,
    active: AtomicBool,
    connected: AtomicBool,
    session_gen: AtomicU64,
    backend_name: RwLock<String>,
    model_name: RwLock<String>,
    session_allows_cloud: AtomicBool,
    last_status: RwLock<String>,
    player: Mutex<Option<audio_engine::StreamingPcmPlayer>>,
}

impl DuplexBridge {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            start_lock: Mutex::new(()),
            state_lock: Mutex::new(()),
            child: Mutex::new(None),
            stdin: Mutex::new(None),
            active: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            session_gen: AtomicU64::new(0),
            backend_name: RwLock::new("idle".into()),
            model_name: RwLock::new(String::new()),
            session_allows_cloud: AtomicBool::new(false),
            last_status: RwLock::new("stopped".into()),
            player: Mutex::new(None),
        }
    }

    /// Atomic snapshot `(active, backend_name, session_allows_cloud)` under `state_lock` (zero torn reads during restart!).
    pub fn air_gap_snapshot(&self) -> (bool, String, bool) {
        let _st = self.state_lock.lock();
        (
            self.active.load(Ordering::Acquire),
            self.backend_name.read().clone(),
            self.session_allows_cloud.load(Ordering::Acquire),
        )
    }

    /// Teardown helper for reader thread (`disconnected` / EOF): NEVER acquires `stdin.lock()`
    /// before killing/dropping `child` outside `state_lock` (eliminates pipe-stall deadlock!).
    fn teardown_if_gen(&self, expected_gen: u64, new_status: Option<String>) -> bool {
        let (owned, old_p, old_c) = {
            let _st = self.state_lock.lock();
            if self.session_gen.load(Ordering::Acquire) != expected_gen {
                (false, None, None)
            } else {
                self.connected.store(false, Ordering::Release);
                self.active.store(false, Ordering::Release);
                self.session_allows_cloud.store(false, Ordering::Release);
                self.clear_playback_now();
                let p = self.player.lock().take();
                let c = self.child.lock().take();
                *self.backend_name.write() = "idle".into();
                *self.model_name.write() = String::new();
                if let Some(st) = new_status {
                    *self.last_status.write() = st;
                }
                (true, p, c)
            }
        };
        if !owned {
            return false;
        }
        // Drop WASAPI stream & kill child OUTSIDE `state_lock` first so any blocked `stdin.write_all` unblocks!
        drop(old_p);
        drop(old_c);
        let old_s = {
            let _st = self.state_lock.lock();
            if self.session_gen.load(Ordering::Acquire) == expected_gen {
                self.stdin.lock().take()
            } else {
                None
            }
        };
        drop(old_s);
        true
    }

    /// Instantly flushes Duplex audio buffer (<0.1 ms, safe from Global Panic Stop!).
    pub fn clear_playback_now(&self) {
        if let Some(pl_guard) = self.player.try_lock()
            && let Some(pl) = pl_guard.as_ref()
        {
            pl.clear();
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn is_connected(&self) -> bool {
        self.active.load(Ordering::Acquire) && self.connected.load(Ordering::Acquire)
    }

    /// `gemini-live-1` supports mid-session `input` with `mode="immediate"`; `gemini-live-duplex-1` & PersonaPlex are audio-stream only.
    pub fn supports_mid_session_text(&self) -> bool {
        let b = self.backend_name.read();
        let m = self.model_name.read();
        *b == "gemini_live" && !m.to_ascii_lowercase().contains("duplex")
    }

    /// Both `gemini-live-1` and `gemini-live-duplex-1` support continuous 1 FPS `input.video.append` screen frames!
    pub fn supports_video_stream(&self) -> bool {
        *self.backend_name.read() == "gemini_live"
    }

    pub fn status(&self) -> voice_bridge::DuplexStatus {
        voice_bridge::DuplexStatus {
            active: self.is_active(),
            backend: self.backend_name.read().clone(),
            model: self.model_name.read().clone(),
            connected: self.is_connected(),
            note: self.last_status.read().clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_session(
        self: &Arc<Self>,
        api_key: Option<&str>,
        cfg: &sol_types::PersonaPlexConfig,
        lang: sol_types::Language,
        system_instruction: &str,
        tools: serde_json::Value,
        allow_cloud_fallback: bool,
        on_event: Arc<dyn Fn(DuplexInboundEvent) + Send + Sync>,
    ) -> Result<()> {
        anyhow::ensure!(cfg.enabled, "Duplex / PersonaPlex is disabled in config/sol.toml ([voice.personaplex].enabled = false)");
        let _start_guard = self.start_lock.lock();
        self.stop();
        let my_gen = self.session_gen.fetch_add(1, Ordering::AcqRel) + 1;

        let py = self.root.join("workers").join("voicestudio-worker").join(".venv").join("Scripts").join("python.exe");
        let py_bin = if py.is_file() {
            py.to_string_lossy().to_string()
        } else {
            "python".to_string()
        };
        let script = self.root.join("workers").join("voicestudio-worker").join("duplex_worker.py");
        anyhow::ensure!(script.is_file(), "Missing {}", script.display());

        // Open ONE continuous gapless WASAPI streaming output player FIRST (propagate error instead of silently dropping audio!)
        let player = audio_engine::StreamingPcmPlayer::open()
            .context("Failed opening WASAPI Duplex streaming audio output")?;

        let mut cmd = Command::new(py_bin);
        cmd.env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(k) = api_key {
            cmd.env("GEMINI_API_KEY", k);
        } else {
            // Strictly strip any parent-shell GEMINI_API_KEY in Air-Gap Offline mode!
            cmd.env_remove("GEMINI_API_KEY");
        }
        let mut child = cmd.spawn().context("Failed spawning duplex_worker.py")?;
        let stdin = child.stdin.take().context("duplex_worker stdin missing")?;
        let stdout = child.stdout.take().context("duplex_worker stdout missing")?;

        let (backend_wire, model_wire) = if cfg.duplex_backend.eq_ignore_ascii_case("gemini_duplex") {
            ("gemini_live", cfg.gemini_duplex_model.as_str())
        } else if cfg.duplex_backend.eq_ignore_ascii_case("personaplex") {
            ("personaplex", "nvidia/personaplex-7b-v1")
        } else {
            (cfg.duplex_backend.as_str(), cfg.gemini_live_model.as_str())
        };
        let may_touch_cloud = allow_cloud_fallback || backend_wire != "personaplex";

        let mut child_opt = Some(child);
        let mut stdin_opt = Some(stdin);
        let mut player_opt = Some(player);
        // Atomic install check against concurrent `stop()` / Global Panic Stop (drop resources OUTSIDE `state_lock`!)
        let canceled = {
            let _st = self.state_lock.lock();
            if self.session_gen.load(Ordering::Acquire) != my_gen {
                true
            } else {
                audio_engine::clear_audio_stop();
                *self.player.lock() = player_opt.take();
                *self.child.lock() = child_opt.take().map(ManagedChild);
                *self.stdin.lock() = stdin_opt.take();
                *self.backend_name.write() = backend_wire.to_string();
                *self.model_name.write() = model_wire.to_string();
                self.session_allows_cloud.store(may_touch_cloud, Ordering::Release);
                self.active.store(true, Ordering::Release);
                self.connected.store(false, Ordering::Release);
                *self.last_status.write() = "connecting".into();
                false
            }
        };
        if canceled {
            drop(stdin_opt);
            drop(player_opt);
            if let Some(mut c) = child_opt {
                let _ = c.kill();
                let _ = c.wait();
            }
            anyhow::bail!("Duplex start canceled by concurrent stop");
        }

        // Background stdout JSONL reader guarded by `my_gen` + lossy UTF-8 byte reading so non-UTF8 never crashes Duplex!
        let me = self.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut raw_buf = Vec::with_capacity(4096);
            let mut notified_disconnect = false;
            loop {
                raw_buf.clear();
                match reader.read_until(b'\n', &mut raw_buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if me.session_gen.load(Ordering::Acquire) != my_gen {
                    break;
                }
                let line = String::from_utf8_lossy(&raw_buf);
                let trimmed = line.trim();
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                    match v["event"].as_str().unwrap_or("") {
                        "ready" => {
                            let backend = v["backend"].as_str().unwrap_or("gemini_live").to_string();
                            let model = v["model"].as_str().unwrap_or("").to_string();
                            let owned = {
                                let _st = me.state_lock.lock();
                                if me.session_gen.load(Ordering::Acquire) == my_gen {
                                    *me.backend_name.write() = backend.clone();
                                    *me.model_name.write() = model.clone();
                                    *me.last_status.write() = format!("connected:{backend}:{model}");
                                    me.connected.store(true, Ordering::Release);
                                    true
                                } else {
                                    false
                                }
                            };
                            if owned {
                                on_event(DuplexInboundEvent::Ready { backend, model });
                            } else {
                                break;
                            }
                        }
                        "audio_out" => {
                            if let Some(b64) = v["pcm24_b64"].as_str()
                                && let Ok(bytes) = B64.decode(b64)
                            {
                                let samples: Vec<f32> = bytes
                                    .as_chunks::<2>()
                                    .0
                                    .iter()
                                    .map(|c| i16::from_le_bytes(*c) as f32 / 32768.0)
                                    .collect();
                                if let Some(pl) = me.player.lock().as_ref() {
                                    pl.push_mono(&samples, 24_000);
                                }
                            }
                        }
                        "transcript" => {
                            let src = v["source"].as_str().unwrap_or("model").to_string();
                            let txt = v["text"].as_str().unwrap_or("").to_string();
                            let is_final = v["final"].as_bool().unwrap_or(false);
                            on_event(DuplexInboundEvent::Transcript {
                                source: src,
                                text: txt,
                                is_final,
                            });
                        }
                        "interrupted" => {
                            // Flush ONLY Duplex ring buffer (NEVER latch GLOBAL_AUDIO_STOP permanently!)
                            if let Some(pl) = me.player.lock().as_ref() {
                                pl.clear();
                            }
                            on_event(DuplexInboundEvent::Interrupted);
                        }
                        "function_call" => {
                            on_event(DuplexInboundEvent::FunctionCall {
                                call_id: v["call_id"].as_str().unwrap_or("").to_string(),
                                name: v["name"].as_str().unwrap_or("").to_string(),
                                arguments: v["arguments"].clone(),
                            });
                        }
                        "status" => {
                            let st = v["status"].as_str().unwrap_or("").to_string();
                            let owned = {
                                let _st = me.state_lock.lock();
                                if me.session_gen.load(Ordering::Acquire) == my_gen {
                                    *me.last_status.write() = st.clone();
                                    true
                                } else {
                                    false
                                }
                            };
                            if owned {
                                on_event(DuplexInboundEvent::Status(st));
                            } else {
                                break;
                            }
                        }
                        "error" => {
                            let msg = v["message"].as_str().unwrap_or("duplex error").to_string();
                            let owned = {
                                let _st = me.state_lock.lock();
                                if me.session_gen.load(Ordering::Acquire) == my_gen {
                                    *me.last_status.write() = format!("error:{msg}");
                                    true
                                } else {
                                    false
                                }
                            };
                            if owned {
                                on_event(DuplexInboundEvent::Error(msg));
                            } else {
                                break;
                            }
                        }
                        "disconnected" => {
                            let reason = v["reason"].as_str().unwrap_or("closed").to_string();
                            if me.teardown_if_gen(my_gen, Some(format!("disconnected:{reason}"))) {
                                notified_disconnect = true;
                                on_event(DuplexInboundEvent::Disconnected(reason));
                            }
                            break;
                        }
                        _ => {}
                    }
                }
            }
            let status_override = if notified_disconnect {
                None
            } else {
                Some("disconnected:worker_exited".into())
            };
            if me.teardown_if_gen(my_gen, status_override) && !notified_disconnect {
                on_event(DuplexInboundEvent::Disconnected("worker_exited".into()));
            }
        });

        let personaplex_url = voice_bridge::build_personaplex_ws_url(
            &cfg.endpoint,
            &cfg.voice_prompt,
            system_instruction,
            None,
        )
        .unwrap_or_else(|_| cfg.endpoint.clone());

        let start_cmd = serde_json::json!({
            "cmd": "start",
            "backend": backend_wire,
            "model": model_wire,
            "voice": cfg.gemini_live_voice,
            "lang": lang.locale(),
            "system_instruction": system_instruction,
            "tools": tools,
            "personaplex_url": personaplex_url,
            "allow_cloud_fallback": allow_cloud_fallback,
        });
        if let Err(e) = self.send_json(&start_cmd) {
            self.stop();
            return Err(e);
        }
        Ok(())
    }

    pub fn send_json(&self, val: &serde_json::Value) -> Result<()> {
        let mut g = self.stdin.lock();
        let stdin = g.as_mut().context("Duplex worker not running")?;
        let line = format!("{}\n", serde_json::to_string(val)?);
        stdin.write_all(line.as_bytes())?;
        stdin.flush()?;
        Ok(())
    }

    /// Streams raw mic samples ONLY once `connected == true` (never fills stdin pipe during startup handshake!).
    pub fn send_mic_f32(&self, samples: &[f32], mic_sr: u32) {
        if !self.is_connected() || samples.is_empty() {
            return;
        }
        let target_sr = 16_000u32;
        let out_len = ((samples.len() as u64 * target_sr as u64) / mic_sr.max(1) as u64).max(1) as usize;
        let mut pcm_bytes = Vec::with_capacity(out_len * 2);
        for i in 0..out_len {
            let src_idx = ((i as u64 * samples.len() as u64) / out_len as u64) as usize;
            let s = samples[src_idx.min(samples.len() - 1)].clamp(-1.0, 1.0);
            let q = (s * 32767.0) as i16;
            pcm_bytes.extend_from_slice(&q.to_le_bytes());
        }
        let _ = self.send_json(&serde_json::json!({
            "cmd": "audio",
            "pcm16_b64": B64.encode(&pcm_bytes),
        }));
    }

    /// Simultaneous Write & Listen: injects typed text into active full-duplex session (`mode: "immediate"` text barge-in!).
    pub fn send_text_immediate(&self, text: &str) -> Result<()> {
        anyhow::ensure!(self.is_connected(), "Duplex session not connected");
        self.send_json(&serde_json::json!({
            "cmd": "text",
            "text": text,
            "immediate": true,
        }))
    }

    /// Skydive live screen feed: pushes a changed desktop JPEG frame into Gemini Live session (`input.video.append`)!
    pub fn send_screen_jpeg_b64(&self, jpeg_b64: &str) -> bool {
        if !self.is_connected() || !self.supports_video_stream() || jpeg_b64.is_empty() {
            return false;
        }
        self.send_json(&serde_json::json!({
            "cmd": "image",
            "jpeg_b64": jpeg_b64,
        }))
        .is_ok()
    }

    pub fn send_tool_result(&self, call_id: &str, name: &str, result: &str, is_error: bool) -> Result<()> {
        self.send_json(&serde_json::json!({
            "cmd": "tool_result",
            "call_id": call_id,
            "name": name,
            "result": result,
            "is_error": is_error,
        }))
    }

    pub fn stop(&self) {
        let (stop_gen, old_player, old_child) = {
            let _st = self.state_lock.lock();
            let next_gen = self.session_gen.fetch_add(1, Ordering::AcqRel) + 1;
            self.connected.store(false, Ordering::Release);
            self.active.store(false, Ordering::Release);
            self.session_allows_cloud.store(false, Ordering::Release);
            // 1. Silence WASAPI player FIRST (<0.1 ms).
            self.clear_playback_now();
            let p = self.player.lock().take();
            let c = self.child.lock().take();
            *self.backend_name.write() = "idle".into();
            *self.model_name.write() = String::new();
            *self.last_status.write() = "stopped".into();
            (next_gen, p, c)
        };
        // 2. Drop player & kill child OUTSIDE `state_lock` -> immediately breaks Windows stdin pipe
        //    so any thread blocked in `send_mic_f32` / `stdin.write_all` unblocks with BrokenPipe!
        drop(old_player);
        drop(old_child);
        // 3. Re-check `stop_gen` under `state_lock` before clearing `stdin` so we NEVER drop a newer session's stdin!
        let old_stdin = {
            let _st = self.state_lock.lock();
            if self.session_gen.load(Ordering::Acquire) == stop_gen {
                self.stdin.lock().take()
            } else {
                None
            }
        };
        drop(old_stdin);
    }
}

impl Drop for DuplexBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_manager_and_team_md_lifecycle() {
        let dir = std::env::temp_dir().join(format!("sol_tasks_test_{}", Uuid::new_v4()));
        let tm = TaskManager::open(&dir).unwrap();
        let (rec, flag) = tm.create_task_record("Research Rust GPU", "Researcher", "Compare options").unwrap();
        assert_eq!(tm.running_count(), 1);
        assert!(!flag.load(Ordering::Acquire));

        let canceled = tm.cancel_task(&rec.id).unwrap();
        assert_eq!(canceled.status, TaskStatus::Canceled);
        assert!(flag.load(Ordering::Acquire));
        assert_eq!(tm.running_count(), 0);
        // Late `finish_task` MUST NOT overwrite Canceled with Idle!
        tm.finish_task(&rec.id, TaskStatus::Idle, "late report");
        let after = tm.list_tasks().into_iter().find(|t| t.id == rec.id).unwrap();
        assert_eq!(after.status, TaskStatus::Canceled);

        let team_path = tm
            .write_team_md(
                "Ship v4",
                &[
                    ("Researcher".into(), "Audit APIs".into(), "Hand off to Builder".into()),
                    ("Builder".into(), "Implement module".into(), "Hand off to Meta".into()),
                ],
            )
            .unwrap();
        let team_txt = std::fs::read_to_string(team_path).unwrap();
        assert!(team_txt.contains("Ship v4"));
        assert!(team_txt.contains("Researcher"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn meeting_recorder_captures_and_returns_transcript() {
        let dir = std::env::temp_dir().join(format!("sol_meet_test_{}", Uuid::new_v4()));
        let mr = MeetingRecorder::open(&dir).unwrap();
        assert!(!mr.is_recording());
        let (title, path) = mr.start(Some("Sprint Sync")).unwrap();
        assert_eq!(title, "Sprint Sync");
        assert!(path.is_file());
        mr.append_utterance("Levi", "Let's ship Duplex mode today.");
        let (_, tail) = mr.current_transcript_tail(5).unwrap();
        assert!(tail.contains("Duplex mode"));
        let (_, _, _, full) = mr.stop().unwrap();
        assert!(full.contains("Levi"));
        assert!(!mr.is_recording());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
