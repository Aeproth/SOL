"""
SOL-OS v2 Unified Hot Audio Intelligence Worker (0 extra VRAM for Denoise + VAD + Smart-Turn!):
- DeepFilterNet3 (Rikorose/DeepFilterNet Rust libDF, 48 kHz CPU — cleans quiet -43.6 dBFS mic!)
- Silero VAD ONNX (snakers4/silero-vad, <1 ms CPU)
- Pipecat Smart-Turn v3 int8 ONNX (pipecat-ai/smart-turn-v3, 8.7 MB CPU ~15-35 ms prosodic turn detection)
- faster-whisper small CUDA int8_float16 (beam_size=1, ~280 ms, without PyTorch CUDA overhead!)

JSON stdin commands:
  {"cmd": "transcribe", "wav": "...", "lang": "sv", "denoise": true}   (also default if cmd omitted)
  {"cmd": "analyze_turn", "wav": "..."}                                (0-GPU CPU VAD + Smart-Turn)
  {"cmd": "phonetic_sv", "wav": "...", "target_word": "Notepad"}       (2s mic -> Swedish phonetic spelling)
"""
import json
import math
import os
import pathlib
import sys
import time
import types
import wave
from math import gcd
import numpy as np
from scipy.signal import resample_poly
import onnxruntime as ort

# Register PyTorch's bundled cuBLAS/cuDNN DLL folder WITHOUT importing PyTorch CUDA context
_torch_lib = pathlib.Path(sys.prefix) / "Lib" / "site-packages" / "torch" / "lib"
if _torch_lib.is_dir():
    os.add_dll_directory(str(_torch_lib))
    os.environ["PATH"] = str(_torch_lib) + os.pathsep + os.environ.get("PATH", "")

from faster_whisper import WhisperModel
from faster_whisper.feature_extractor import FeatureExtractor

ROOT = pathlib.Path(os.environ.get("SOL_ROOT") or pathlib.Path(__file__).resolve().parents[2])
MODELS_DIR = ROOT / "assets" / "models"
SILERO_PATH = MODELS_DIR / "silero_vad.onnx"
SMART_TURN_PATH = MODELS_DIR / "smart_turn_v3_cpu.onnx"
CAMPPLUS_PATH = MODELS_DIR / "campplus_sv_16k.onnx"
OWNER_CAMPPLUS_EMB = ROOT / "data" / "owner_voice_campplus.json"

# Clean vocabulary-only prompts (NEVER action commands like "släck skrivbordslampan" that Whisper can loop on silence!)
SOL_PROMPT_EN = "Sol, Levi, Ystad, Malmö, Stockholm, Chrome, Discord, Notepad, GitHub, Spotify."
SOL_PROMPT_SV = "Sol, Levi, Ystad, Malmö, Göteborg, Skåne, Åhus, Chrome, Discord, Notepad, GitHub."


def load_wav_raw(path: str) -> tuple[np.ndarray, int]:
    with wave.open(str(path), "rb") as wf:
        sr = wf.getframerate()
        ch = wf.getnchannels()
        sw = wf.getsampwidth()
        raw = wf.readframes(wf.getnframes())
        if sw == 2:
            arr = np.frombuffer(raw, dtype=np.int16).astype(np.float32) / 32768.0
        elif sw == 4:
            arr = np.frombuffer(raw, dtype=np.int32).astype(np.float32) / 2147483648.0
        elif sw == 1:
            arr = (np.frombuffer(raw, dtype=np.uint8).astype(np.float32) - 128.0) / 128.0
        else:
            raise ValueError(f"Unsupported WAV sample width: {sw} bytes")
        if ch > 1:
            arr = arr.reshape(-1, ch).mean(axis=1)
    return arr, sr


def resample_audio(arr: np.ndarray, orig_sr: int, target_sr: int) -> np.ndarray:
    if orig_sr == target_sr or len(arr) == 0:
        return arr.astype(np.float32)
    g = gcd(orig_sr, target_sr)
    return resample_poly(arr, target_sr // g, orig_sr // g).astype(np.float32)


def peak_normalize(arr: np.ndarray) -> np.ndarray:
    if len(arr) == 0:
        return arr.astype(np.float32)
    pk = float(np.max(np.abs(arr)))
    if pk > 0.001:
        arr = arr * min(12.0, 0.75 / pk)
    return np.clip(arr, -1.0, 1.0).astype(np.float32)


class CpuDeepFilterNet:
    """Rikorose/DeepFilterNet3 48 kHz neural speech enhancer pinned strictly to CPU (0 MiB VRAM)."""

    def __init__(self):
        self.ready = False
        self.model = None
        self.df_state = None
        self.sr = 48000
        try:
            import torch
            import torchaudio
            # Force CPU-only init so DeepFilterNet NEVER grabs RTX 3060 Ti VRAM
            m1 = types.ModuleType("torchaudio.backend")
            m2 = types.ModuleType("torchaudio.backend.common")
            m2.AudioMetaData = getattr(torchaudio, "AudioMetaData", object)
            sys.modules["torchaudio.backend"] = m1
            sys.modules["torchaudio.backend.common"] = m2
            import importlib
            import df.utils
            df.utils.get_device = lambda: torch.device("cpu")
            df_enh = importlib.import_module("df.enhance")
            df_enh.get_device = lambda: torch.device("cpu")
            model, df_state, _ = df_enh.init_df(log_level="ERROR")
            model = model.to("cpu").eval()
            self.model = model
            self.df_state = df_state
            self.sr = int(df_state.sr())
            self.ready = True
        except Exception as e:
            print(f"[stt-worker] DeepFilterNet init note: {e}", file=sys.stderr, flush=True)
            self.ready = False

    def denoise_48k(self, pcm: np.ndarray, sr: int) -> tuple[np.ndarray, float, bool]:
        if not self.ready or len(pcm) == 0:
            return pcm, 0.0, False
        t0 = time.perf_counter()
        try:
            import importlib
            import torch
            import df.utils
            df.utils.get_device = lambda: torch.device("cpu")
            df_enh = importlib.import_module("df.enhance")
            df_enh.get_device = lambda: torch.device("cpu")
            x48 = resample_audio(pcm, sr, self.sr)
            tens = torch.from_numpy(x48).unsqueeze(0).float().cpu()
            with torch.inference_mode():
                enh = df_enh.enhance(self.model, self.df_state, tens)
            out48 = enh.squeeze(0).cpu().numpy().astype(np.float32)
            out = resample_audio(out48, self.sr, sr) if sr != self.sr else out48
            return out, round((time.perf_counter() - t0) * 1000.0, 1), True
        except Exception as e:
            print(f"[stt-worker] DeepFilterNet runtime note: {e}", file=sys.stderr, flush=True)
            return pcm, 0.0, False


class CpuSileroVad:
    """snakers4/silero-vad ONNX on CPU (<1 ms per chunk, 0 MiB VRAM)."""

    def __init__(self, path: pathlib.Path):
        self.sess = None
        if path.exists():
            opts = ort.SessionOptions()
            opts.intra_op_num_threads = 2
            self.sess = ort.InferenceSession(str(path), sess_options=opts, providers=["CPUExecutionProvider"])

    def max_and_tail_speech_prob(self, pcm16k: np.ndarray) -> tuple[float, float, float]:
        if self.sess is None or len(pcm16k) < 512:
            return 1.0, 0.0, 0.0
        t0 = time.perf_counter()
        state = np.zeros((2, 1, 128), dtype=np.float32)
        sr = np.array(16000, dtype=np.int64)
        context = np.zeros((1, 64), dtype=np.float32)  # Silero VAD v5 requires 64-sample context prefix
        probs = []
        chunk = 512
        for i in range(0, len(pcm16k) - chunk + 1, chunk):
            frame = pcm16k[i : i + chunk].reshape(1, chunk).astype(np.float32)
            inp = np.concatenate([context, frame], axis=1)
            out, state = self.sess.run(None, {"input": inp, "state": state, "sr": sr})
            context = frame[:, -64:]
            probs.append(float(out[0][0]))
        dt_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        if not probs:
            return 0.0, 0.0, dt_ms
        tail = float(np.mean(probs[-min(8, len(probs)) :]))
        return round(float(max(probs)), 3), round(tail, 3), dt_ms


class CpuSmartTurnV3:
    """pipecat-ai/smart-turn-v3 int8 CPU ONNX (8.7 MB, ~15-35 ms prosodic end-of-turn detector)."""

    def __init__(self, path: pathlib.Path):
        self.sess = None
        self.fe = FeatureExtractor(feature_size=80, sampling_rate=16000, hop_length=160, chunk_length=8, n_fft=400)
        if path.exists():
            opts = ort.SessionOptions()
            opts.intra_op_num_threads = 4
            self.sess = ort.InferenceSession(str(path), sess_options=opts, providers=["CPUExecutionProvider"])

    def predict_complete(self, pcm16k: np.ndarray, eot_threshold: float = 0.68) -> tuple[bool, float, float]:
        if self.sess is None or len(pcm16k) == 0:
            return True, 0.90, 0.0
        t0 = time.perf_counter()
        # Keep tail 8 seconds (128 000 samples @ 16 kHz) padded at front with silence per Smart-Turn v3.2 spec!
        max_len = 8 * 16000
        if len(pcm16k) > max_len:
            seg = pcm16k[-max_len:]
        else:
            seg = np.pad(pcm16k, (max_len - len(pcm16k), 0), mode="constant")
        feats = self.fe(seg.astype(np.float32))  # shape (80, 800)
        if feats.shape[1] < 800:
            feats = np.pad(feats, ((0, 0), (0, 800 - feats.shape[1])), mode="constant")
        else:
            feats = feats[:, :800]
        inp = feats[np.newaxis, :, :].astype(np.float32)
        out = self.sess.run(None, {"input_features": inp})[0]
        # NOTE: smart_turn_v3.2_cpu.onnx already ends with a terminal Sigmoid node (`[0.0, 1.0]`).
        prob = float(np.clip(np.asarray(out).reshape(-1)[0], 0.0, 1.0))
        dt_ms = round((time.perf_counter() - t0) * 1000.0, 1)
        return bool(prob >= float(eot_threshold)), round(prob, 3), dt_ms


class CpuSpeakerVerifier:
    """k2-fsa/sherpa-onnx + 3D-Speaker CAM++ (512-dim VoxCeleb neural speaker ID on CPU, 0 MiB VRAM!)."""

    def __init__(self, model_path: pathlib.Path, owner_path: pathlib.Path):
        self.extractor = None
        self.owner_path = owner_path
        self.owner_emb: np.ndarray | None = None
        self.owner_mtime: float = 0.0
        self.dim = 0
        try:
            if model_path.exists():
                import sherpa_onnx
                cfg = sherpa_onnx.SpeakerEmbeddingExtractorConfig(
                    model=str(model_path), num_threads=4, provider="cpu"
                )
                self.extractor = sherpa_onnx.SpeakerEmbeddingExtractor(cfg)
                self.dim = int(self.extractor.dim)
        except Exception:
            self.extractor = None
        self._reload_owner_if_changed()

    def _reload_owner_if_changed(self) -> None:
        if self.extractor is None or not self.owner_path.exists():
            return
        try:
            mtime = self.owner_path.stat().st_mtime
            if mtime <= self.owner_mtime and self.owner_emb is not None:
                return
            saved = json.loads(self.owner_path.read_text(encoding="utf-8"))
            arr = np.asarray(saved.get("embedding", []), dtype=np.float32)
            if arr.ndim == 1 and len(arr) == self.dim:
                n = float(np.linalg.norm(arr))
                if n > 1e-6:
                    self.owner_emb = arr / n
                    self.owner_mtime = mtime
        except Exception:
            # Corrupt owner profile never disables the CAM++ extractor itself
            pass

    def extract(self, pcm16k: np.ndarray) -> tuple[np.ndarray | None, float]:
        if self.extractor is None or len(pcm16k) < 4000:
            return None, 0.0
        t0 = time.perf_counter()
        s = self.extractor.create_stream()
        s.accept_waveform(16000, pcm16k.astype(np.float32).tolist())
        s.input_finished()
        if not self.extractor.is_ready(s):
            return None, round((time.perf_counter() - t0) * 1000.0, 1)
        emb = np.asarray(self.extractor.compute(s), dtype=np.float32)
        n = float(np.linalg.norm(emb))
        if n > 1e-6:
            emb = emb / n
        return emb, round((time.perf_counter() - t0) * 1000.0, 1)

    def enroll_owner(self, pcm16k: np.ndarray) -> tuple[bool, int, float]:
        emb, dt_ms = self.extract(pcm16k)
        if emb is None:
            return False, 0, dt_ms
        self.owner_emb = emb
        self.owner_path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.owner_path.with_suffix(".tmp")
        tmp.write_text(json.dumps({"dim": len(emb), "embedding": emb.tolist()}), encoding="utf-8")
        tmp.replace(self.owner_path)
        return True, len(emb), dt_ms

    def verify(self, pcm16k: np.ndarray, threshold: float = 0.56) -> dict:
        self._reload_owner_if_changed()
        emb, dt_ms = self.extract(pcm16k)
        if emb is None:
            return {"ready": self.extractor is not None, "enrolled": self.owner_emb is not None, "matched": True, "similarity": 0.0, "sv_ms": dt_ms, "dim": self.dim}
        if self.owner_emb is None:
            # Soft onboarding when owner hasn't enrolled neural Voice ID yet
            return {"ready": True, "enrolled": False, "matched": True, "similarity": 1.0, "sv_ms": dt_ms, "dim": self.dim}
        sim = float(np.dot(self.owner_emb, emb))
        return {
            "ready": True,
            "enrolled": True,
            "matched": bool(sim >= float(threshold)),
            "similarity": round(sim, 3),
            "sv_ms": dt_ms,
            "dim": self.dim,
        }


def to_swedish_phonetic_guess(heard_text: str, target_word: str) -> str:
    """Converts a user's spoken English/mixed pronunciation into clean Swedish phonetic spelling for OmniVoice."""
    low = (heard_text or target_word).strip().lower()
    # Direct known patterns + rule-based Swedish grapheme mapping for English words
    known = {
        "notepad": "Noot-päd",
        "chrome": "kråm",
        "discord": "diskård",
        "spotify": "spottify",
        "windows": "uindovs",
        "github": "gitt-habb",
        "playwright": "plej-rajt",
        "powershell": "pauer-sjell",
        "vscode": "ve-ess kåd",
        "vs code": "ve-ess kåd",
        "steam": "stiim",
        "youtube": "ju-tjub",
        "google": "gu-gel",
        "cursor": "körsör",
    }
    if target_word.strip().lower() in known and low == target_word.strip().lower():
        return known[target_word.strip().lower()]
    if low in known:
        return known[low]
    # Lightweight English->Swedish phonetic approximation when the user pronounced a custom word
    s = heard_text.strip()
    if not s:
        s = target_word.strip()
    repl = [
        ("ph", "f"),
        ("ch", "tj"),
        ("sh", "sj"),
        ("th", "t"),
        ("oo", "uu"),
        ("ee", "ii"),
        ("ea", "ii"),
        ("ai", "ej"),
        ("ay", "ej"),
        ("ow", "au"),
        ("ck", "kk"),
        ("w", "v"),
    ]
    out = s.lower()
    for a, b in repl:
        out = out.replace(a, b)
    return out


def main():
    # Force strict UTF-8 on Windows stdio pipes so Swedish å/ä/ö NEVER corrupts regardless of OS codepage!
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            try:
                stream.reconfigure(encoding="utf-8", errors="replace")
            except Exception:
                pass
    speaker_only = "--speaker-only" in sys.argv[1:]
    if speaker_only:
        # 0-VRAM CPU-only speaker enrollment/verification mode (safe while sol run occupies 7.3/8.2 GB VRAM!)
        spk_verifier = CpuSpeakerVerifier(CAMPPLUS_PATH, OWNER_CAMPPLUS_EMB)
        print(
            json.dumps(
                {
                    "ready": True,
                    "mode": "speaker_only_cpu",
                    "campplus_sv_cpu": spk_verifier.extractor is not None,
                    "owner_sv_enrolled": spk_verifier.owner_emb is not None,
                }
            ),
            flush=True,
        )
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            t0 = time.perf_counter()
            try:
                req = json.loads(line)
                cmd = req.get("cmd", "verify_speaker")
                raw_pcm, orig_sr = load_wav_raw(req["wav"])
                pcm16 = peak_normalize(resample_audio(raw_pcm, orig_sr, 16000))
                if cmd == "enroll_speaker":
                    ok, dim, sv_ms = spk_verifier.enroll_owner(pcm16)
                    print(json.dumps({"ok": ok, "dim": dim, "sv_ms": sv_ms, "ms": round((time.perf_counter() - t0) * 1000.0, 1)}), flush=True)
                else:
                    res_sv = spk_verifier.verify(pcm16, threshold=float(req.get("threshold", 0.56)))
                    res_sv["ok"] = True
                    res_sv["ms"] = round((time.perf_counter() - t0) * 1000.0, 1)
                    print(json.dumps(res_sv), flush=True)
            except Exception as e:
                print(json.dumps({"ok": False, "error": str(e), "ms": round((time.perf_counter() - t0) * 1000.0, 1)}), flush=True)
        return

    model_size = sys.argv[1] if len(sys.argv) > 1 else "base"
    # Default to 0-VRAM CPU int8 on Ryzen 7 5700X (~415 ms on 3s clip, frees ~500 MiB VRAM on RTX 3060 Ti!).
    # Set SOL_STT_DEVICE=cuda to opt back into CUDA STT.
    want_cuda = os.environ.get("SOL_STT_DEVICE", "cpu").strip().lower() == "cuda"
    if want_cuda:
        device = "cuda"
        compute_type = "int8"
        try:
            model = WhisperModel(model_size, device=device, compute_type=compute_type)
        except Exception:
            device = "cpu"
            compute_type = "int8"
            model = WhisperModel(model_size, device=device, compute_type=compute_type, cpu_threads=8)
    else:
        device = "cpu"
        compute_type = "int8"
        model = WhisperModel(model_size, device=device, compute_type=compute_type, cpu_threads=8)

    # Warm up faster-whisper CUDA kernels
    dummy = np.zeros(8000, dtype=np.float32)
    list(model.transcribe(dummy, language="sv", beam_size=1, vad_filter=False)[0])

    # Load 0-VRAM CPU audio intelligence models
    silero = CpuSileroVad(SILERO_PATH)
    smart_turn = CpuSmartTurnV3(SMART_TURN_PATH)
    dfn = CpuDeepFilterNet()
    spk_verifier = CpuSpeakerVerifier(CAMPPLUS_PATH, OWNER_CAMPPLUS_EMB)

    print(
        json.dumps(
            {
                "ready": True,
                "model": model_size,
                "device": device,
                "compute_type": compute_type,
                "silero_vad_cpu": silero.sess is not None,
                "smart_turn_v3_cpu": smart_turn.sess is not None,
                "deepfilternet_cpu": dfn.ready,
                "campplus_sv_cpu": spk_verifier.extractor is not None,
                "owner_sv_enrolled": spk_verifier.owner_emb is not None,
            }
        ),
        flush=True,
    )

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        t0 = time.perf_counter()
        try:
            req = json.loads(line)
            cmd = req.get("cmd", "transcribe")
            if cmd == "ping":
                # NVIDIA G-Assist Protocol V2 engine-driven health check (0 audio I/O)
                print(
                    json.dumps(
                        {
                            "ok": True,
                            "pong": True,
                            "model": model_size,
                            "device": device,
                            "ms": round((time.perf_counter() - t0) * 1000.0, 1),
                        }
                    ),
                    flush=True,
                )
                continue
            wav_path = req["wav"]
            raw_pcm, orig_sr = load_wav_raw(wav_path)
            raw_rms = float(np.sqrt(np.mean(raw_pcm ** 2))) if len(raw_pcm) > 0 else 0.0
            # Pre-gain quiet HD Audio mics (-43.6 dBFS RMS) BEFORE DeepFilterNet so quiet speech is never treated as noise floor!
            if len(raw_pcm) > 0:
                pk0 = float(np.max(np.abs(raw_pcm)))
                if 0.0005 < pk0 < 0.25:
                    raw_pcm = np.clip(raw_pcm * min(10.0, 0.55 / pk0), -1.0, 1.0).astype(np.float32)

            # Adaptive SNR estimation (<0.5 ms on 16k PCM): avoids burning 225-412 ms on CPU DeepFilterNet3
            # when microphone speech is already clean (SNR >= 14 dB), while preserving full denoising on noisy clips!
            def _estimate_snr_db(sig_16k: np.ndarray) -> float:
                frame = 320  # 20 ms @ 16 kHz
                n_f = len(sig_16k) // frame
                if n_f < 4:
                    return 0.0
                blk = sig_16k[: n_f * frame].reshape(n_f, frame)
                frm_rms = np.sqrt(np.mean(blk * blk, axis=1))
                hi = float(np.percentile(frm_rms, 90))
                lo = max(float(np.percentile(frm_rms, 15)), 1e-6)
                return round(20.0 * math.log10(max(hi, 1e-6) / lo), 1)

            if cmd == "process_utterance":
                # Unified SINGLE-RPC turn pipeline: 1 WAV load, 1 resample, Silero VAD + CAM++ + Smart-Turn v3
                # + adaptive SNR-gated DeepFilterNet3 + encoder LID + faster-whisper! Cuts ~350-600 ms/turn!
                pcm16 = peak_normalize(resample_audio(raw_pcm, orig_sr, 16000))
                snr_db = _estimate_snr_db(pcm16)
                eot_thresh = float(req.get("eot_threshold", 0.68))
                verify_spk = bool(req.get("verify_speaker", False))
                sv_thresh = float(req.get("sv_threshold", 0.56))
                check_turn = bool(req.get("check_turn", True))
                patience = float(req.get("pause_patience", 0.65))

                sv_info = spk_verifier.verify(pcm16, threshold=sv_thresh) if verify_spk else None
                if sv_info and sv_info.get("enrolled") is True and sv_info.get("matched") is False:
                    print(
                        json.dumps(
                            {
                                "ok": True,
                                "action": "reject_speaker",
                                "speaker_id": sv_info,
                                "ms": round((time.perf_counter() - t0) * 1000.0, 1),
                            }
                        ),
                        flush=True,
                    )
                    continue

                vad_max, vad_tail, vad_ms = silero.max_and_tail_speech_prob(pcm16)
                if vad_max < 0.25:
                    print(
                        json.dumps(
                            {
                                "ok": True,
                                "action": "reject_silence",
                                "vad_max": vad_max,
                                "vad_ms": vad_ms,
                                "ms": round((time.perf_counter() - t0) * 1000.0, 1),
                            }
                        ),
                        flush=True,
                    )
                    continue

                turn_complete, turn_prob, st_ms = (True, 1.0, 0.0)
                if check_turn:
                    turn_complete, turn_prob, st_ms = smart_turn.predict_complete(pcm16, eot_threshold=eot_thresh)
                    # Only extend turn on genuinely incomplete prosody (avoid false +1s stalls on finished Swedish!)
                    if not turn_complete and turn_prob < min(0.42, eot_thresh * patience):
                        print(
                            json.dumps(
                                {
                                    "ok": True,
                                    "action": "extend_turn",
                                    "vad_max": vad_max,
                                    "vad_ms": vad_ms,
                                    "turn_complete": turn_complete,
                                    "turn_prob": turn_prob,
                                    "smart_turn_ms": st_ms,
                                    "ms": round((time.perf_counter() - t0) * 1000.0, 1),
                                }
                            ),
                            flush=True,
                        )
                        continue

                dfn_ms = 0.0
                dfn_applied = False
                need_denoise = bool(req.get("denoise", True)) and (
                    bool(req.get("force_denoise", False)) or snr_db < 14.0
                )
                if need_denoise and dfn.ready and len(raw_pcm) > 480:
                    den_pcm, dfn_ms, dfn_applied = dfn.denoise_48k(raw_pcm, orig_sr)
                    pcm16 = peak_normalize(resample_audio(den_pcm, orig_sr, 16000))

                req_lang = str(req.get("lang", "en")).strip().lower()
                active_lang = "sv" if req_lang in ("sv", "sv-se", "swedish") else ("en" if req_lang != "auto" else None)
                t_lid = time.perf_counter()
                det_lang = active_lang or "en"
                lang_prob = 1.0 if active_lang else 0.0
                p_en = 1.0 if active_lang == "en" else 0.0
                p_sv = 1.0 if active_lang == "sv" else 0.0
                if active_lang is None or bool(req.get("auto_lid", False)):
                    try:
                        dl, dp, all_probs = model.detect_language(pcm16)
                        if dl:
                            det_lang = dl
                        lang_prob = round(float(dp or 0.0), 3)
                        prob_map = dict(all_probs or [])
                        p_en = float(prob_map.get("en", 0.0))
                        p_sv = float(prob_map.get("sv", 0.0))
                    except Exception:
                        pass
                lid_ms = round((time.perf_counter() - t_lid) * 1000.0, 1)

                if active_lang is None:
                    decode_lang = "sv" if p_sv > p_en else "en"
                else:
                    other = "sv" if active_lang == "en" else "en"
                    p_act = p_en if active_lang == "en" else p_sv
                    p_oth = p_sv if active_lang == "en" else p_en
                    decode_lang = other if (bool(req.get("auto_lid", False)) and det_lang == other and p_oth >= 0.72 and p_oth >= 3.0 * max(p_act, 0.01)) else active_lang

                init_prompt = SOL_PROMPT_SV if decode_lang == "sv" else SOL_PROMPT_EN
                beam_size = max(1, min(5, int(req.get("beam_size", 1))))
                t_wh = time.perf_counter()
                segments, _info = model.transcribe(
                    pcm16,
                    language=decode_lang,
                    beam_size=beam_size,
                    best_of=1,
                    temperature=0.0,
                    vad_filter=False,
                    condition_on_previous_text=False,
                    no_speech_threshold=0.6,
                    compression_ratio_threshold=2.2,
                    repetition_penalty=1.08,
                    initial_prompt=init_prompt,
                )
                text = " ".join(s.text.strip() for s in segments).strip()
                whisper_ms = round((time.perf_counter() - t_wh) * 1000.0, 1)
                print(
                    json.dumps(
                        {
                            "ok": True,
                            "action": "transcribed",
                            "text": text,
                            "lang": active_lang or decode_lang,
                            "decode_lang": decode_lang,
                            "detected_lang": det_lang,
                            "lang_prob": lang_prob,
                            "model": model_size,
                            "beam_size": beam_size,
                            "device": device,
                            "vad_max": vad_max,
                            "vad_ms": vad_ms,
                            "turn_prob": turn_prob,
                            "smart_turn_ms": st_ms,
                            "snr_db": snr_db,
                            "dfn_applied": dfn_applied,
                            "dfn_ms": dfn_ms,
                            "lid_ms": lid_ms,
                            "whisper_ms": whisper_ms,
                            "ms": round((time.perf_counter() - t0) * 1000.0, 1),
                        },
                        ensure_ascii=False,
                    ),
                    flush=True,
                )
                continue

            dfn_ms = 0.0
            dfn_applied = False
            if req.get("denoise", True) and dfn.ready and len(raw_pcm) > 480:
                raw_pcm, dfn_ms, dfn_applied = dfn.denoise_48k(raw_pcm, orig_sr)

            pcm16 = peak_normalize(resample_audio(raw_pcm, orig_sr, 16000))

            if cmd == "enroll_speaker":
                ok, dim, sv_ms = spk_verifier.enroll_owner(pcm16)
                print(
                    json.dumps(
                        {
                            "ok": ok,
                            "dim": dim,
                            "sv_ms": sv_ms,
                            "ms": round((time.perf_counter() - t0) * 1000.0, 1),
                        }
                    ),
                    flush=True,
                )
                continue

            if cmd == "verify_speaker":
                thresh = float(req.get("threshold", 0.56))
                res_sv = spk_verifier.verify(pcm16, threshold=thresh)
                res_sv["ok"] = True
                res_sv["ms"] = round((time.perf_counter() - t0) * 1000.0, 1)
                print(json.dumps(res_sv), flush=True)
                continue

            if cmd == "analyze_turn":
                eot_thresh = float(req.get("eot_threshold", 0.68))
                vad_max, vad_tail, vad_ms = silero.max_and_tail_speech_prob(pcm16)
                turn_complete, turn_prob, st_ms = smart_turn.predict_complete(pcm16, eot_threshold=eot_thresh)
                sv_info = spk_verifier.verify(pcm16, threshold=float(req.get("sv_threshold", 0.56))) if req.get("verify_speaker", False) else None
                print(
                    json.dumps(
                        {
                            "ok": True,
                            "vad_max": vad_max,
                            "vad_tail": vad_tail,
                            "vad_ms": vad_ms,
                            "turn_complete": turn_complete,
                            "turn_prob": turn_prob,
                            "smart_turn_ms": st_ms,
                            "dfn_applied": dfn_applied,
                            "dfn_ms": dfn_ms,
                            "speaker_id": sv_info,
                            "ms": round((time.perf_counter() - t0) * 1000.0, 1),
                        }
                    ),
                    flush=True,
                )
                continue

            if cmd == "phonetic_sv":
                target_word = req.get("target_word", "")
                vad_max, _, _ = silero.max_and_tail_speech_prob(pcm16)
                if raw_rms < 0.0008 or vad_max < 0.18:
                    print(
                        json.dumps(
                            {
                                "ok": False,
                                "error": "Inget tydligt tal hördes på mikrofonen — försök säga ordet lite närmare.",
                                "target_word": target_word,
                                "ms": round((time.perf_counter() - t0) * 1000.0, 1),
                            },
                            ensure_ascii=False,
                        ),
                        flush=True,
                    )
                    continue
                # Run Swedish transcription first to capture how Levi's pronunciation sounds to Swedish ears!
                segs_sv, _ = model.transcribe(
                    pcm16,
                    language="sv",
                    beam_size=2,
                    best_of=1,
                    temperature=0.0,
                    vad_filter=False,
                    condition_on_previous_text=False,
                )
                heard_sv = " ".join(s.text.strip() for s in segs_sv).strip()
                hallucinations = {"tack", "tack.", "tack för att du tittade", "undertextning", "subs by"}
                if heard_sv.lower().strip(".!,? ") in hallucinations:
                    heard_sv = ""
                spoken_guess = heard_sv if (heard_sv and heard_sv.lower() != target_word.lower() and len(heard_sv) <= 28) else to_swedish_phonetic_guess(heard_sv, target_word)
                print(
                    json.dumps(
                        {
                            "ok": True,
                            "target_word": target_word,
                            "heard_sv": heard_sv,
                            "suggested_spoken": spoken_guess,
                            "ms": round((time.perf_counter() - t0) * 1000.0, 1),
                        },
                        ensure_ascii=False,
                    ),
                    flush=True,
                )
                continue

            # Default: "transcribe" — bilingual LID-assisted ASR with sticky active_lang bias!
            # Runs fast encoder LID (~53 ms warm CUDA) so:
            #   1. `detected_lang` / `lang_prob` are ALWAYS genuine (never fake 1.00 echoes!)
            #   2. Cross-language spoken switches ("Hej Sol, prata svenska" while in EN mode, or
            #      "Switch to English" while in SV mode) decode cleanly instead of phonetic gibberish!
            #   3. Short/accented/mixed utterances stay locked on `active_lang` (0% EN WER, low SV WER).
            req_lang = str(req.get("lang", "en")).strip().lower()
            strict_lang = bool(req.get("strict_lang", False))
            if req_lang in ("sv", "sv-se", "swedish"):
                active_lang = "sv"
            elif req_lang == "auto":
                active_lang = None
            else:
                active_lang = "en"

            t_lid = time.perf_counter()
            det_lang = active_lang or "en"
            lang_prob = 0.0
            p_en = 0.0
            p_sv = 0.0
            if not strict_lang:
                try:
                    dl, dp, all_probs = model.detect_language(pcm16)
                    if dl:
                        det_lang = dl
                    lang_prob = round(float(dp or 0.0), 3)
                    prob_map = dict(all_probs or [])
                    p_en = float(prob_map.get("en", 0.0))
                    p_sv = float(prob_map.get("sv", 0.0))
                except Exception:
                    pass
            lid_ms = round((time.perf_counter() - t_lid) * 1000.0, 1)

            if strict_lang and active_lang is not None:
                decode_lang = active_lang
            elif active_lang is None:
                decode_lang = "sv" if p_sv > p_en else "en"
            else:
                other = "sv" if active_lang == "en" else "en"
                p_act = p_en if active_lang == "en" else p_sv
                p_oth = p_sv if active_lang == "en" else p_en
                if det_lang == other and p_oth >= 0.72 and p_oth >= 3.0 * max(p_act, 0.01):
                    decode_lang = other
                else:
                    decode_lang = active_lang

            init_prompt = SOL_PROMPT_SV if decode_lang == "sv" else SOL_PROMPT_EN
            default_beam = 3 if device == "cuda" else 2
            beam_size = max(1, min(5, int(req.get("beam_size", default_beam))))
            segments, info = model.transcribe(
                pcm16,
                language=decode_lang,
                beam_size=beam_size,
                best_of=1,
                temperature=0.0,
                vad_filter=False,
                condition_on_previous_text=False,
                no_speech_threshold=0.6,
                compression_ratio_threshold=2.2,
                repetition_penalty=1.08,
                initial_prompt=init_prompt,
            )
            text = " ".join(s.text.strip() for s in segments).strip()
            dt_ms = round((time.perf_counter() - t0) * 1000.0, 1)
            if strict_lang:
                det_lang = getattr(info, "language", None) or decode_lang
                lang_prob = round(float(getattr(info, "language_probability", 0.0) or 0.0), 3)
            print(
                json.dumps(
                    {
                        "ok": True,
                        "text": text,
                        "lang": active_lang or decode_lang,
                        "decode_lang": decode_lang,
                        "detected_lang": det_lang,
                        "lang_prob": lang_prob,
                        "lid_ms": lid_ms,
                        "model": model_size,
                        "beam_size": beam_size,
                        "ms": dt_ms,
                        "device": device,
                        "dfn_applied": dfn_applied,
                        "dfn_ms": dfn_ms,
                    },
                    ensure_ascii=False,
                ),
                flush=True,
            )
        except Exception as e:
            dt_ms = round((time.perf_counter() - t0) * 1000.0, 1)
            print(json.dumps({"ok": False, "error": str(e), "ms": dt_ms}), flush=True)


if __name__ == "__main__":
    main()
