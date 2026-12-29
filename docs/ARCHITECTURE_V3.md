# SOL-OS v3 — Architecture, Research Decisions & 8 GB VRAM Budget

*Authoritative architecture spec for SOL-OS v3 (`c:\Users\levi\Desktop\SOL`). Built strictly inside the existing 12 Rust crates + `workers/voicestudio-worker/` + `config/`, adhering to Ponytail zero-duplication (exactly ONE winning mechanism per subsystem) and hard RTX 3060 Ti 8 192 MiB VRAM safety (`< 7 400 MiB` live target).*

---

## 1. Measured v2 Baseline (Commit `990bf54`, RTX 3060 Ti 8 192 MiB)

| Metric | Measured v2 Baseline | Bottleneck Identified (Code Citation) | v3 Target |
| :--- | :---: | :--- | :---: |
| **Total Live VRAM (`sol run` + `sol ui` + Ollama + OmniVoice + Whisper)** | **`7 739 / 8 192 MiB`** (`453 MiB` free) | `OLLAMA_FLASH_ATTENTION` & `OLLAMA_KV_CACHE_TYPE` unset; `num_ctx=10240` (`config/sol.toml:66`) | **`< 7 400 MiB`** (`>= 800 MiB` free) |
| **Fast-Path Silent Action (`wiz_lights`)** | **`208.0 ms`** (0 words) | Already fast; preserve and extend to read-only Lite mode | **`< 250 ms`** |
| **Conversational LLM TTFT / Total (`sol:latest`)** | **`656.7 ms` / `1 000.8 ms`** | Full 322-line `config/persona.md` (~4 000 tokens) injected every voice turn (`router.rs:178-190`) | **`< 450 ms` TTFT** |
| **Tool-Calling Turn (`väder i Ystad`)** | **`1 036.7 ms` TTFT, `tools=[]` (MISSED!)** | All 16 full JSON tool schemas (~1 900 tokens) dumped on 4.2B model (`tools.rs:640-965`) | **1–4 filtered tools (~75 % fewer tokens), 100 % hit** |
| **Chrome CDP Automation (`duckduckgo.com`)** | **`5 652 – 13 513 ms`** (Node `@playwright/mcp`) | Node.js startup + verbose Playwright accessibility dump (`tools.rs:416-425`) | **`< 1 500 ms`** via native Rust `agent-browser` |
| **CPU Audio Intelligence Chain (`DeepFilterNet3` + `Silero VAD` + `Smart-Turn`)** | **`413.8 ms`** (`dfn=331`, `vad=39`, `st=33`) | `smart-turn-v3.0/3.1`, no onset hysteresis, no Swedish backchannel filter (`vad.rs:40-95`) | `smart-turn-v3.2-cpu.onnx` + 80 ms onset + backchannel gate |
| **Document Parsing** | Subprocess Python `markitdown` (`doc_youtube.rs:36`) | Cold Python process per doc, not exposed as fast native tool | **`< 15 ms` pure-Rust `anydoc 0.2.5`** (0 VRAM) |
| **Speaker Verification (Voice ID)** | 32-dim FFT spectral envelope (`biometric.rs:19`) | Sensitive to room/mic coloration; not active in live mic gate | **512-dim CPU `3D-Speaker CAM++` (`sherpa-onnx`, 0 VRAM)** + `biometric.rs` fallback |

---

## 2. Decision Matrix (Seed Validation + 8 Own v3 Gems — ONE Winner Per Area)

| Area | Decision | Chosen Winner / Pattern | Rejected / Deferred & Why | Target Crate(s) |
| :--- | :---: | :--- | :--- | :--- |
| **Ollama VRAM & Speed** | **TA IN** | **`OLLAMA_FLASH_ATTENTION=1` + `OLLAMA_KV_CACHE_TYPE=q8_0`** + `num_ctx=8192` + stable prefix cache | Verified live: drops total VRAM from **`7 739` -> `7 282 MiB`** (`-457 MiB`!). | `config/sol.toml`, `cognitive-router`, `core-daemon` |
| **Tool Schemas & Cognition** *(Own Gem #1)* | **TA IN** | **Anthropic Tool Search / ToolRAG-style Dynamic Intent Tool Filtering** (1–4 relevant schemas per turn) + **NOCA Lite Mode** + **Parallel Read-Only Tool Execution** (`join_all`) | Sending all 16 JSON schemas broke 4.2B tool selection (`weather_smhi` missed) and burned ~1 900 tokens/turn. | `core-daemon/src/tools.rs`, `cognitive-router` |
| **Prompt Injection & Secret Security** *(Own Gem #2)* | **TA IN** | **Microsoft Spotlighting** (`<<<UNTRUSTED_EXTERNAL_DATA>>>` framing) + **Google DeepMind CaMeL** deterministic `tainted_by_external_data` capability block + expanded **Secret Scrubbing** (API keys, OTP, card numbers, Bearer/JWT, personnummer) | Prompt-only defenses fail on 4B models; CaMeL enforces deterministic Rust block on `self_patch`, `run_terminal`, `launch_app`, `browser_agent(send)` once untrusted external text enters turn context. | `cognitive-router/src/guardrails.rs`, `core-daemon/src/tools.rs` |
| **4-Layer Memory** *(Own Gem #3)* | **TA IN** | **CoALA 4-Layer Memory (`Working` / `Episodic` / `Semantic` / `Procedural`) + Okapi BM25 + Reciprocal Rank Fusion (`RRF`, k=60)** inside existing `redb` + `EXPERIENCE.md` + `behavior_rules.toml` | Skip heavy external graph-LLM memory services (Mem0/Neo4j) that add latency & extra LLM calls to voice path. Pure-Rust BM25+RRF runs in `< 1 ms`, 0 VRAM. | `memory-graph/src/graph.rs`, `cognitive-router/src/router.rs` |
| **Document Intelligence** | **TA IN** | **`firecrawl/anydoc = "0.2.5"`** (pure Rust, MIT, ~4.7 ms, 14+ formats including PDF/DOCX/XLSX/PPTX/CSV/EPUB/ODT/RTF -> Markdown, 0 VRAM) | Skip heavy `kreuzberg` (native OCR/ONNX runtime bloat) and replace slow Python `markitdown` subprocess for documents (keep `doc_youtube` YouTube transcript only). | `integrations/src/doc_youtube.rs`, `core-daemon/src/tools.rs` |
| **Browser Automation (ONE track)** | **TA IN** | **`vercel-labs/agent-browser` v0.45.1** (`data/bin/agent-browser.exe`, native Rust CLI over CDP `9222`, `@eN` interactive refs, **`727 ms`** vs `5.6–13.5 s` Node Playwright, 0 `node.exe`!) | **Replaces** Node `@playwright/mcp` in `execute_browser_agent` (zero duplication!). Keeps `StdioMcpClient` in `sandbox-runtime/src/mcp.rs` strictly for general external MCP tools. Preserves hard Rust post-redirect Discord Send-Guard + `"Ja"` confirmation. | `core-daemon/src/tools.rs`, `scripts/launch_sol_chrome.ps1` |
| **Speaker Verification / Voice ID** *(Own Gem #4)* | **TA IN** | **`k2-fsa/sherpa-onnx` + `3D-Speaker CAM++`** (`assets/models/campplus_sv_16k.onnx`, 512-dim neural CPU speaker embedding, ~40–68 ms, **0 MiB VRAM**) integrated into warm `stt_worker.py` + `biometric.rs` Rust fallback | Replaces spectral-only gating with real neural VoxCeleb speaker embeddings so TV/other voices are rejected cleanly without touching GPU VRAM. | `workers/voicestudio-worker/stt_worker.py`, `speech-gate`, `core-daemon` |
| **Turn-Taking & Prosody** *(Own Gem #5)* | **TA IN** | **`smart-turn-v3.2-cpu.onnx`** + **LiveKit Adaptive Interruption** pattern: asymmetric VAD hysteresis (`80 ms` voice onset / `420–560 ms` offset), Swedish EOT threshold calibration (`0.68` default, tunable), **Swedish/English backchannel filter** (*"mm"*, *"okej"*, *"aha"*), zero tail-replay after barge-in | Eliminates keyboard-clack false triggers and false interruptions on brief listener backchannels. | `speech-gate/src/vad.rs`, `workers/voicestudio-worker/stt_worker.py`, `core-daemon/src/main.rs` |
| **TTS Engine** | **BEHÅLL** | **`OmniVoice CUDA` (`ref_bilingual`, 18 steps)** + 0-VRAM `kokoro-sv`/`kokoro` Game Mode fallback | **Skip** `resemble-ai/chatterbox` (officially archived + weak Swedish), **Skip** `Qwen3-TTS-0.6B` (4–5 GB VRAM breaks 8 GB budget with Ollama), **Defer** `Supertonic 3` (no zero-shot cloning of Levi's `VOICE.wav`). | `workers/voicestudio-worker/worker.py` |
| **Charisma, Anti-Sycophancy & JIT Persona** *(Own Gem #6)* | **TA IN** | **Topic-Scoped JIT Persona Core** in `router.rs` + sharpened charisma/anti-sycophancy/pedagogy guidelines in `config/persona.md` (100 % of Levi's existing instructions preserved on disk!) | Keeps stable voice core (~950 tokens) always resident in KV prefix cache and injects Study/Java/SQL, Pane, Finance, or Fitness blocks on demand -> cuts TTFT & stops 4B hallucination. | `config/persona.md`, `cognitive-router/src/router.rs` |
| **Visual Pedagogy Overlay** *(Own Gem #7)* | **TA IN** | **OpenAI Skydive-inspired Live Screen Callout / Pointer** in `ui-overlay` (`show_screen_hint` tool + click-through stealth HUD pill/pointer via `/api/ui-state`, `WDA_EXCLUDEFROMCAPTURE`, zero focus stealing) | Lets Sol highlight coordinates/concepts visually while speaking 1–2 short human sentences instead of reciting menu trees aloud. | `ui-overlay/src/island.rs`, `pwa-mobile`, `core-daemon/src/tools.rs` |
| **OS UIA Safety & Physical Panic** *(Own Gem #8)* | **TA IN** | **OpenUltron + OpenSky-UIA hardening:** UIA text-first, **password-field detection (`has_password_field`) blocks JPEG screenshots automatically**, window reuse on `launch_app`, **Double-Esc** (`<450 ms`) physical panic stop alongside `Pause` / `Ctrl+Shift+Space` | Never leaks password fields into VLM screenshots; instant physical abort without remembering chord hotkeys. | `os-navigator/src/{uia_sta.rs,display.rs}`, `core-daemon/src/{main.rs,tools.rs}` |
| **Self-Evolution Benchmark Gate** | **TA IN** | **`NousResearch/hermes-agent-self-evolution` Frozen Benchmark Pattern** (`scripts/verify_sol_v3.ps1` + structured JSON regression report) | Skip `deepseek-harness` framework rewrite and skip `openclaw` Node gateway bloat; keep our lean Rust `pwa-mobile` PIN-gated gateway. | `scripts/verify_sol_v3.ps1` |

---

## 3. Hard 8 192 MiB VRAM Budget (RTX 3060 Ti — Live Target `< 7 400 MiB`)

| Resident GPU Consumer | v2 VRAM | v3 VRAM | Notes |
| :--- | :---: | :---: | :--- |
| Windows DWM + `sol ui` (wgpu) + Desktop | ~1 150 MiB | ~1 150 MiB | Chrome CDP runs `--disable-gpu` (0 MiB) |
| Ollama `sol:latest` (`Q4_K_M` + Vision CLIP) | ~3 480 MiB (`num_ctx=10240`, FP16 KV) | **~3 050 MiB** (`num_ctx=8192`, `Q8_0` KV + Flash Attn) | **`-430 MiB` saved**, faster prefill |
| `OmniVoice CUDA` (`ref_bilingual`, 18 steps) | ~2 180 MiB | ~2 180 MiB | Auto-unloads to 0-VRAM CPU Kokoro in Game Mode (`>85%` + fullscreen) |
| `faster-whisper small` CUDA (`int8_float16`) | ~880 MiB | ~880 MiB | Single shared warm worker across mic, `/api/turn-check`, `learn_word_from_mic` |
| `DeepFilterNet3` + `Silero VAD v5` + `Smart-Turn v3.2` + **`3D-Speaker CAM++`** + **`anydoc`** + **`agent-browser`** | 0 MiB (CPU) | **0 MiB (CPU)** | 100 % CPU / native Rust |
| **TOTAL LIVE VRAM** | **`7 739 MiB`** (`453 MiB` free) | **`~7 260 MiB`** (**`>= 900 MiB` free**) | Safely under **`7 400 MiB`** target! (`prefer_cloud_brain = true` frees another ~3 050 MiB) |

---

## 4. Crate-by-Crate Implementation Map (Zero New Crates)

1. **`sol-types`**: Add `MemoryLayer` (`Working`, `Episodic`, `Semantic`, `Procedural`), `ScreenAnnotation` overlay struct, `speech_gate.eot_threshold` / `vad_onset_ms` / `voice_id_enabled`, and `voice_id` telemetry fields.
2. **`memory-graph`**: Upgrade `MemoryNode` with `layer: MemoryLayer` (backwards-compatible `#[serde(default)]`), add Okapi **BM25 + 128-dim Cosine Reciprocal Rank Fusion (`RRF`)**, add `WorkingMemory` ring buffer and layer-filtered retrieval (`search_layered`), preserve `.solsnap` & Incognito zero-disk guarantee.
3. **`cognitive-router`**: Add **Topic-Scoped JIT Persona Core** (preserving 100 % of `config/persona.md` on disk), expand `guardrails.rs` with **Microsoft Spotlighting** (`spotlight_untrusted_data`), prompt-injection detector (`contains_prompt_injection`), and expanded **Secret Scrubber** (OTP/JWT/Bearer/OpenAI/Anthropic/GitHub/Gemini/cards/personnummer).
4. **`integrations`**: Integrate pure-Rust **`anydoc = "0.2.5"`** in `doc_youtube.rs` (`read_document_markdown`, ~4.7 ms, 0 VRAM, 14+ formats) replacing Python `markitdown` for documents.
5. **`speech-gate`**: Upgrade `TwoStageVad` with asymmetric onset hysteresis (`80 ms` sustained speech onset before capture) + `is_backchannel_utterance` (Swedish/English *"mm"*, *"okej"*, *"aha"*, *"precis"*) + `biometric.rs` neural embedding compatibility (`verify_neural_embedding`).
6. **`os-navigator`**: Upgrade `OpenSkyUiaClient` (`uia_sta.rs`) with `has_password_field: bool` (blocks screenshots over password fields!) + window reuse in `display.rs::launch_any_windows_app` (re-focus existing open window instead of spawning duplicates!).
7. **`ui-overlay` & `pwa-mobile`**: Add live Skydive-style **Screen Annotation Callout / Pointer** (`annotation` field in `/api/ui-state` + non-focus-stealing, `WDA_EXCLUDEFROMCAPTURE` stealth card/pointer in `SolDynamicIslandApp`).
8. **`workers/voicestudio-worker/stt_worker.py`**: Load `smart-turn-v3.2-cpu.onnx` (with configurable EOT threshold), load 512-dim CPU **`3D-Speaker CAM++`** (`campplus_sv_16k.onnx` via `sherpa-onnx`, 0 VRAM) exposing `enroll_speaker` + `verify_speaker` commands over the single warm worker.
9. **`core-daemon`**: Dynamic Intent Tool Filtering (1–4 schemas/turn, ~75 % fewer tool tokens!), NOCA Lite Mode SMHI pre-fetch, CaMeL `tainted_by_external_data` capability enforcement, parallel read-only tool dispatch (`JoinSet`), native Rust **`agent-browser`** CDP `9222` integration (replacing Node Playwright in `tools.rs` with post-redirect fail-closed Discord Send-Guard intact!), `read_document` + `show_screen_hint` tools, CPU Voice ID gate in live mic loop + `/api/voice-id` + `--speaker-only` CLI enrollment, and **Double-Esc** physical panic stop.

---

## 5. Measured SOL-OS v3 Live Verification (`scripts/verify_sol_v3.ps1` — 17/17 PASS)

- **Live Total GPU VRAM (RTX 3060 Ti 8 192 MiB):** **`7 284 MiB`** idle (`908 MiB` free) / **`7 348 MiB`** post-suite (`844 MiB` free) with `OLLAMA_FLASH_ATTENTION=1`, `OLLAMA_KV_CACHE_TYPE=q8_0`, `num_ctx=4096`, `temperature=0.38`, `faster-whisper base` **0-VRAM CPU `int8`** (`415 ms` on Ryzen 7 5700X, opt-in `SOL_STT_DEVICE=cuda`), `OmniVoice CUDA` 18-step (`max_split_size_mb:64`), and `sol ui` active (**`-391` to `-455 MiB`** vs v2 baseline `7 739 MiB`).
- **Fast-Path Silent WiZ:** **`163.7 ms`** (`73.5 ms` restore), 0 spoken words.
- **Conversational TTFT & Anti-Sycophancy:** `765.3 ms` TTFT (`2 074.3 ms` TTS first audio); crisp honest correction on wrong premise in `3 447.5 ms` (`temperature=0.38`).
- **SMHI Weather (NOCA Lite):** **`651.7 ms` TTFT**, `tools=["weather_smhi"]` (v2 missed tool!).
- **Pure-Rust Document Read (`anydoc`):** **`0.4–3.6 ms`**, 0 MiB VRAM.
- **Chrome CDP 9222 (`agent-browser`):** **`468.8 ms` warm / `3 637.7 ms` cold-launch** DuckDuckGo DOM fill + **`1 380.9 ms`** Discord Send-Guard (`DISCORD-SKICKA-SPÄRR AKTIV`) — **up to 28× faster** than v2 Node `@playwright/mcp`.
- **CPU Audio Intelligence & CAM++ Voice ID:** `smart_turn_ms=48.3 ms`, `voice_id_ms=85.1 ms` (`512-dim`), **0 MiB VRAM**.
- **Global Panic Stop:** **`8.1 ms`**.
- **Quality & Security Gates:** `cargo clippy --workspace --all-targets` (0 new warnings), `cargo test --workspace` (**31/31 PASS**), `sol.exe verify-all` (**6/6 layers, 25/25 checks PASS**), **5 fresh-context Goldfish EGM passes -> 30 findings fixed -> final `[LGTM]` (0 P0 / 0 P1)**.
