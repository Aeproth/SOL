# SOL-OS

**SOL-OS** is a local-first Rust personal AI desktop companion for Windows 11 featuring a movable **Skydive-style floating icon and live-streaming text bubble**, **direct Google Gemini Voice** (`gemini-3.8-flash-lite-tts` with 0 MiB local GPU VRAM), instant **Text / Voice mode switching**, **OpenSky-UIA** desktop automation, **NVIDIA NOCA v0.0.2** sight-bound UI reconciliation, **NVIDIA G-Assist** live RTX GPU diagnostics, and **Windows DPAPI** encrypted secret storage.

## Key Features

- **Skydive Floating Companion (`crates/ui-overlay`):** Two independently draggable transparent always-on-top native Windows viewports — a compact geometric **Sol trigger pill** and a **live-streaming Skydive text bubble** with a 1-click `[ Text | Voice ]` toggle, `EN / SV` language switch, hybrid typing input bar, saved desktop positions, and `WDA_EXCLUDEFROMCAPTURE` screen-share stealth.
- **Instant Skydive Text & Direct Gemini Voice:**
  - **Text mode (default):** True Gemini SSE token streaming (`:streamGenerateContent?alt=sse`) directly into the Skydive bubble (~450–650 ms first token, zero TTS wait).
  - **Voice mode:** Direct streaming **Gemini Voice** (`gemini-3.8-flash-lite-tts` -> 24 kHz PCM over SSE, ~420–600 ms TTFA, 0 MiB local GPU VRAM) with live barge-in cancellation and selectable studio voices (`Sulafat`, `Fola`, `Kore`, `Despina`, `Vindemiatrix`, `Aoede`).
  - Switch anytime via the UI toggle or by saying/typing *"Switch to voice"* / *"Switch to text"* (*"Byt till röst"* / *"Byt till text"*).
- **Persistent Context & Sticky Language Control:** 12-turn (24-message) secret-redacted conversation history persisted in `redb` across restarts, automatic episodic memory capture, Guest Mode isolation, and sticky English/Swedish language locking.
- **Audio Intelligence & Push-to-Talk Dictation:** Local CPU `DeepFilterNet3` (adaptive SNR-gated), `Silero VAD v5`, `Smart-Turn v3.2`, 512-dim `CAM++` Voice ID, pure-Rust WebRTC AEC3 (`sonora`), `faster-whisper` ASR, and `cjpais/Handy`-style global push-to-talk dictation (`Ctrl+Alt+Space`).
- **Desktop, Browser & Hardware Control (NVIDIA NOCA + G-Assist Patterns):**
  - OpenSky-UIA desktop navigation with NOCA monotonic `state_id` sight-bound reconciliation & Observe-Act-Verify editor input.
  - Chrome CDP (`9222`) automation via `agent-browser` with mandatory explicit confirmation before sending Discord messages, plus CaMeL & Spotlighting prompt-injection defenses.
  - Live NVML RTX GPU telemetry (`gpu_diagnostics`), local WiZ smart lighting over UDP, SMHI open weather, and ConPTY sandboxed terminal execution.

## Workspace Architecture (12 Rust Crates)

- `crates/sol-types` — Shared config, events, `ResponseMode`, `Language`, and contracts
- `crates/core-daemon` — Main `sol` binary, live agent runtime, DPAPI vault, NVML watchdog, and HTTP/PWA server
- `crates/cognitive-router` — Gemini SSE streaming, Gemini Streaming TTS, local Ollama fallback, fast-path router, and guardrails
- `crates/memory-graph` — Persistent `redb` hybrid memory, working notes, and `age + zstd` encrypted snapshots
- `crates/audio-engine` — WASAPI capture/playback, WebRTC AEC3, broadcast DSP, and earcons
- `crates/speech-gate` — Two-stage VAD, 4-way TurnJudge, prosody analysis, and dictation text cleaner
- `crates/voice-bridge` — Speech text normalizer, pronunciation rules, and `iceoryx2` zero-copy IPC primitives
- `crates/os-navigator` — Dedicated STA OpenSky-UIA scanner, DXGI capture, window/editor automation, and fast file index
- `crates/integrations` — WiZ UDP controller, SMHI weather, Chrome CDP bridge, and pure-Rust document reader
- `crates/sandbox-runtime` — Wasmtime sandbox, ConPTY terminal guard, and Level A/B self-patcher
- `crates/ui-overlay` — Native WGPU/egui Skydive movable Sol icon, streaming text bubble, and terminal TUI
- `crates/pwa-mobile` — Direct LAN/Tailscale PIN-authenticated mobile PWA

## Quick Start (Windows 11)

```powershell
# 1. Copy local example configs (kept out of Git)
Copy-Item config\shared_lore.example.md config\shared_lore.md
Copy-Item config\wiz_devices.example.toml config\wiz_devices.toml

# 2. Build release binary
cargo build --release --workspace

# 3. Store your Gemini API key securely in Windows DPAPI (zero plaintext on disk)
.\target\release\sol.exe setup

# 4. Run diagnostics and start SOL daemon + Skydive floating UI
.\target\release\sol.exe doctor
.\target\release\sol.exe run
.\target\release\sol.exe ui
```

## Testing & Verification

```powershell
cargo test --workspace -q
cargo clippy --workspace --all-targets --message-format=short
.\target\release\sol.exe verify-all
```

## Third-Party Attributions & Privacy

See [THIRD_PARTY_LICENSES.md](./THIRD_PARTY_LICENSES.md) for open-source licenses and attributions. No API keys, credentials, local databases, browser profiles, or cloned third-party voice recordings are tracked in this repository.
