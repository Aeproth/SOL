# SOL-OS — Contrastive Experience Library (`EXPERIENCE.md`, Harness² Pattern)
# Structured lessons learned from verified live runs and owner corrections.
# Format: [Date] Situation -> Observed Issue -> Verified Rule -> Evidence

- [2026-12-25] Simple Mechanical Commands -> Speaking "Släcker lampan nu." felt chatty and slowed down response -> Apply `ActionFeedbackPolicy` (Silent-First: 0 spoken words + `done.wav` earcon for WiZ/app-open/volume) -> Sub-500 ms silent execution (`301.7 ms` live).
- [2026-12-25] Win11 Notepad Multi-Step Automation -> L0 fast-path hijacked `"öppna Notepad och skriv..."` and `SendInput` fired before the editor pane had UIA focus -> Bypass L0 on multi-action cues, wait for `GetForegroundWindow` + `400 ms` + focus editor canvas, paste UTF-16 atomically, then verify typed text via Observe-Act-Verify.
- [2026-12-25] Chrome 159 CDP + Discord -> Chrome >=136 rejects `--remote-debugging-port=9222` on default `User Data` -> Launch dedicated persistent profile `data/chrome-sol-profile` with `--disable-gpu` via `scripts/launch_sol_chrome.ps1` and attach `agent-browser` over CDP with mandatory Discord send-confirmation gate.
- [2026-12-29] Skydive Text + Direct Gemini Voice -> Local cloned TTS consumed ~2.5-3.5 GB VRAM and had ~1.5 s TTFA -> Removed legacy voice cloning completely; default to instant streaming Skydive Text bubble (~450 ms first token, 0 ms TTS) with 1-click switch to Direct Gemini Voice (`gemini-3.8-flash-lite-tts`, ~420-600 ms TTFA, 0 MiB local GPU VRAM).
