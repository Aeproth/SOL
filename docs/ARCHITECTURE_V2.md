# SOL-OS v2 — Unified Single-Pattern Architecture (`ARCHITECTURE_V2.md`)

Hardware Target: **Windows 11 Pro · AMD Ryzen 7 5700X (8C/16T) · 16 GB RAM · NVIDIA RTX 3060 Ti (8 192 MiB VRAM)**  
Hard Design Rule: **Zero Duplication — exactly ONE winning component/pattern per subsystem**, staying strictly under **8 192 MiB VRAM** with zero WDDM PCIe thrashing.

---

## 1. Selected Components & GitHub Reference Mapping

| Subsystem | Selected Implementation in `SOL-OS v2` | Reference Pattern Adopted | Excluded Duplicates & Why |
| :--- | :--- | :--- | :--- |
| **TTS Voice Engine** | `k2-fsa/OmniVoice` CUDA (`voicestudio-worker/worker.py`, `num_steps=18`, `ref_bilingual`, 20 ms cosine fades + 100 ms silence padding, 18 ms crossfade) + **0-VRAM CPU Fallback** (`kokoro-sv` + `kokoro` 82M) | `debpalash/VoiceStudio`, `KoljaB/RealtimeTTS` (sentence buffering + crossfade), `hexgrad/kokoro` | `NVIDIA/personaplex` (7B, ~20 GB VRAM, English-only); `microsoft/VibeVoice-Realtime-0.5B` (English/Chinese only, no Swedish cloning); `chatterbox` (duplicate GPU model). |
| **Mic Denoise, VAD & Turn-Taking** | 0-VRAM CPU chain inside `stt_worker.py`: `Rikorose/DeepFilterNet` (`deepfilterlib` Rust `libDF`, 48 kHz CPU) → `snakers4/silero-vad` v5 ONNX (`<1 ms` CPU) → `pipecat-ai/smart-turn-v3` int8 ONNX (`8.7 MB`, ~35 ms CPU) → `faster-whisper small` CUDA (`int8_float16`, `beam_size=1`) | `Rikorose/DeepFilterNet`, `snakers4/silero-vad`, `pipecat-ai/smart-turn`, `pipecat-ai/pipecat` (AEC echo gate & non-blocking barge-in) | `KoljaB/RealtimeSTT` / `RealtimeVoiceChat` / `livekit/agents` / `ten-framework` / `openWakeWord` (avoids spawning parallel audio daemons; patterns merged directly into our single Rust + `stt_worker.py` loop). |
| **Push-to-Talk Dictation** | Built-in **`Ctrl+Alt+Space`** mode in `sol run` reusing the open 48 kHz WASAPI mic + `DeepFilterNet` + `faster-whisper small` CUDA + `speech_gate::clean_dictation_text` + Win32 Clipboard Save → `Ctrl+V` → Clipboard Restore (`os-navigator/src/display.rs`) | **`cjpais/Handy`** (Rust Push-to-Talk dictation pipeline) | No separate Tauri/whisper.cpp app (0 extra VRAM, 0 model duplication). |
| **Silent-First Feedback & Earcons** | `ActionFeedbackPolicy` (`config/sol.toml` `[feedback]`) + cached 50–80 ms soft WAV earcons (`assets/sounds/{ack_ok,working,done,error}.wav`) | `pipecat-ai/pipecat` silent tool frames + Apple minimalist sound design | Eliminates verbal narration on mechanical actions (WiZ lights, single app launch, media, dictation). |
| **Bilingual Pronunciation & Self-Learning** | Hot-reloaded `config/pronunciation.toml` (<5 ms RAM reload in `normalizer.rs`) + `assets/voice/ref_bilingual.{wav,txt,pt}` (seamless sv+en from Sol's `VOICE.wav`) + `learn_pronunciation` + `learn_word_from_mic` (*"Sol, lär dig säga [ord]"*) | Custom Sol voice-preserving design (no spliced WAV clips!) | Never splices raw user mic WAV into TTS; always speaks in Sol's own cloned voice. |
| **Windows Computer Use** | `os-navigator` (`display.rs` + `uia_sta.rs` + `action_ladder.rs`) upgraded with **Observe → Act → Verify** (`focus_editor_type_and_verify` for Win11 tabbed Notepad, 400 ms settle + editor canvas click + non-destructive readback) + tightened `fast_path.rs` | `NVIDIA/NOCA` & `microsoft/UFO` (Observe-Act-Verify & policy gating) | `trycua/cua` / `simular-ai/agent-s` / `microsoft/OmniParser` (avoids VM/extra GPU VLM overhead since `sol:latest` already carries a 333M CLIP Vision projector in VRAM). |
| **Chrome & Discord Autonomy** | Real Rust **`StdioMcpClient`** (`crates/sandbox-runtime/src/mcp.rs`, `rmcp 3.17` / MCP `2025-03-26`) driving **`@playwright/mcp --cdp-endpoint http://127.0.0.1:9222`** + `scripts/launch_sol_chrome.ps1` (persistent `data/chrome-sol-profile` for Chrome 159) + **Hard Discord Send-Guard** | `block/goose` + `0xPlaygrounds/rig` + `zeroclaw` (Rust core ↔ MCP boundary) + `microsoft/playwright-mcp` Accessibility Tree | `browser-use/browser-use` (avoids heavy Python LangChain loop inside Rust core). |
| **Open Web Research** | **`Panniantong/Agent-Reach`** (`uv tool install`, exposed as `web_reach` in `tools.rs`) for GitHub API, Exa semantic search, Jina Reader, Reddit, YouTube | `Panniantong/Agent-Reach` | Zero-API-fee structured JSON web access, 0 MiB VRAM. |
| **Self-Improvement & Memory** | Local `redb` causal graph + hybrid search (`crates/memory-graph`) + `config/behavior_rules.toml` + **`config/EXPERIENCE.md`** + `learn_preference` + `self_patch.rs` (Level A atomic hot-reload w/ backups; Level B `self-patch/<name>` git branch + `cargo test` + `clippy` + explicit `"OK"` gate) | **`google-research/harness2`** (`EXPERIENCE.md` contrastive reflection) + **`rsi-gear/gear`** / **`MSR-Orchard/Self-HPO`** (verified patch gates) | `mem0ai/mem0` (avoids duplicating our existing 0-VRAM Rust `redb` vector+graph store). |
| **VRAM Governance & Safety** | Active **`VramOrchestrator`** (`crates/core-daemon/src/gpu_guard.rs`, 5s NVML watchdog, Game Mode auto-unload to `kokoro-sv`/`kokoro`, `GEMINI_API_KEY` cloud-brain switch) + Global Panic Stop (`Pause` / `Ctrl+Shift+Space` / *"STOPP SOL"*, `<20 ms`) | `NVIDIA/NOCA` safety gating + hardware-enforced 8 192 MiB ceiling | Prevents WDDM PCIe thrashing and protects fullscreen games automatically. |

---

## 2. RTX 3060 Ti 8 192 MiB VRAM Budget

| Mode | GPU Resident Models | CPU-Only (0 MiB VRAM) | Total VRAM |
| :--- | :--- | :--- | ---: |
| **Local Default (0 API keys)** | `sol:latest` (`num_ctx=8192` + 333M CLIP Vision, ~3.4–3.9 GB) + `OmniVoice CUDA` (`18` steps + `empty_cache()`, ~2.1 GB) + `faster-whisper small` (~0.35–0.45 GB) + `sol ui` & Windows DWM (~1.1 GB) | `DeepFilterNet3`, `silero-vad` v5, `smart-turn-v3`, `@playwright/mcp`, `Agent-Reach`, `redb`, `OpenSky-UIA` | **`~7 100 – 7 700 / 8 192 MiB`** |
| **Cloud Brain (`GEMINI_API_KEY` set)** | `sol:latest` unloaded (`keep_alive: 0`) → ~3.5–4.0 GB freed; `OmniVoice` + `faster-whisper` only | Gemini API + same 0-VRAM audio/MCP/memory stack | **`~3 600 / 8 192 MiB`** |
| **Auto Game Mode (Fullscreen GPU >85 %)** | `OmniVoice` + `sol:latest` unloaded (`gc.collect() + empty_cache()`) | `kokoro-sv` (sv) + `kokoro` 82M (en) | **`< 150 MiB` (Sol)** |
