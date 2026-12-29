# Post-Mortem Lessons Log (`lessons.md`, #334, #425, #656)
# Format: [Date] Situation -> What Failed -> Verified Fix -> Priority Weight

- [2026-12-25] RTX 3060 Ti 8 GB VRAM + 16 GB RAM -> Loading OmniVoice + Ollama + Whisper simultaneously risks CUDA OOM -> Enforce 3-mode VRAM Arbitrator (Hybrid / Local-Offload / Game Mode) + GPU_IDLE_TIMEOUT=300s.
- [2026-12-25] Biometric Voice Lock vs TTS Reference -> `Desktop\VOICE.wav` is Sol's female output voice, NOT Levi's mic voice -> Always keep owner biometric enrollment separate (`owner_voiceprint.bin`).
- [2026-12-25] Swedish Fallback TTS -> Official Kokoro 82M lacks Swedish -> Pair `sherpa-onnx` Piper `sv_SE` (Swedish) with Kokoro 82M (English) for zero-VRAM bilingual fallback.
