"""
SOL-OS Full-Duplex Simultaneous Talk+Listen / Write+Listen Worker.
Supports two real backends over JSONL stdin/stdout:
  1. `gemini_live` (default — 0 MiB local GPU VRAM, works on 8 GB RTX 3060 Ti Free Tier!):
     Connects to Google Gemini Live Interactions API (`wss://generativelanguage.googleapis.com/v1beta/interactions/live`):
       - `gemini-live-1`: continuous 16 kHz mic PCM input + 24 kHz PCM audio output + `mode="immediate"` text barge-in + tools!
       - `gemini-live-duplex-1`: true overlapping full-duplex audio peers on one continuous timeline + 200ms zero-PCM keepalive!
  2. `personaplex`:
     Connects to an NVIDIA PersonaPlex (`NVIDIA/personaplex` `moshi/server.py`) WebSocket server using exact binary frames:
     `0x00` handshake, `0x01` audio, `0x02` UTF-8 text token.
     Note: Local PersonaPlex-7B requires 16-24 GB VRAM + Linux/WSL2 `libopus-dev` — automatically falls back cleanly to `gemini_live` if unreachable!

Protocol (JSONL on stdin -> JSONL on stdout):
  IN:
    {"cmd": "start", "backend": "gemini_live"|"personaplex", "model": "gemini-live-1", "voice": "Fola", "lang": "en-US",
     "system_instruction": "...", "tools": [...], "personaplex_url": "wss://127.0.0.1:8998/api/chat"}
    {"cmd": "audio", "pcm16_b64": "..."}            # continuous 16 kHz 16-bit mono PCM mic chunks
    {"cmd": "text", "text": "...", "immediate": true} # simultaneous typed text / immediate barge-in!
    {"cmd": "tool_result", "call_id": "...", "name": "...", "result": "...", "is_error": false}
    {"cmd": "stop"}
    {"cmd": "ping"}
  OUT:
    {"event": "ready", "backend": "...", "model": "...", "interaction_id": "..."}
    {"event": "audio_out", "pcm24_b64": "..."}
    {"event": "transcript", "source": "user"|"model", "text": "...", "final": false}
    {"event": "interrupted"}
    {"event": "function_call", "call_id": "...", "name": "...", "arguments": {...}}
    {"event": "status", "status": "..."}
    {"event": "error", "message": "..."}
"""

import asyncio
import base64
import json
import os
import ssl
import sys
import urllib.parse
import urllib.request
from typing import Any, Dict, Optional

if hasattr(sys.stdin, "reconfigure"):
    sys.stdin.reconfigure(encoding="utf-8", errors="replace")
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

import numpy as np
import websockets

try:
    import sphn  # Optional PersonaPlex Opus codec (requires libopus-dev on Linux/WSL2)
except Exception:
    sphn = None

GEMINI_API_BASE = "https://generativelanguage.googleapis.com/v1beta"
GEMINI_LIVE_WS = "wss://generativelanguage.googleapis.com/v1beta/interactions/live"
ZERO_PCM_16K_200MS_B64 = base64.b64encode(b"\x00" * (16000 * 2 // 5)).decode("ascii")


def emit(obj: Dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def create_gemini_live_interaction(
    api_key: str,
    model: str,
    voice: str,
    language: str,
    system_instruction: str,
    tools: list,
) -> str:
    is_duplex = "duplex" in model.lower()
    thinking_level = "low" if is_duplex else "minimal"
    body: Dict[str, Any] = {
        "model": model,
        "store": False,
        "system_instruction": system_instruction or "You are Sol, a sharp, warm, concise personal AI partner.",
        "generation_config": {
            "thinking_level": thinking_level,
            "speech_config": [{"voice": voice or "Fola", "language": language or "en-US"}],
        },
    }
    if tools:
        body["tools"] = tools

    req = urllib.request.Request(
        f"{GEMINI_API_BASE}/interactions",
        data=json.dumps(body).encode("utf-8"),
        headers={
            "Content-Type": "application/json",
            "x-goog-api-key": api_key,
        },
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=20) as resp:
        data = json.loads(resp.read().decode("utf-8"))
        iid = data.get("id") or data.get("name") or ""
        if not iid:
            raise RuntimeError(f"Live interaction creation returned no id: {data}")
        return iid


class DuplexSession:
    def __init__(self) -> None:
        self.ws: Any = None
        self.backend: str = "none"
        self.model: str = ""
        self.interaction_id: str = ""
        self.recv_task: Optional[asyncio.Task] = None
        self.keepalive_task: Optional[asyncio.Task] = None
        self.audio_tx_task: Optional[asyncio.Task] = None
        self.video_tx_task: Optional[asyncio.Task] = None
        self.audio_queue: asyncio.Queue[str] = asyncio.Queue(maxsize=32)
        self.video_queue: asyncio.Queue[str] = asyncio.Queue(maxsize=2)
        self.last_audio_sent: float = 0.0
        self.running: bool = False
        self.opus_writer: Any = None
        self.opus_reader: Any = None

    async def stop(self) -> None:
        self.running = False
        for t in (self.video_tx_task, self.audio_tx_task, self.keepalive_task, self.recv_task):
            if t and not t.done():
                t.cancel()
        self.video_tx_task = None
        self.audio_tx_task = None
        self.keepalive_task = None
        self.recv_task = None
        for q in (self.audio_queue, self.video_queue):
            while not q.empty():
                try:
                    q.get_nowait()
                except Exception:
                    break
        if self.ws is not None:
            try:
                if self.backend == "gemini_live":
                    await asyncio.wait_for(
                        self.ws.send(json.dumps({"event_type": "interaction.complete"})),
                        timeout=1.0,
                    )
            except Exception:
                pass
            try:
                await asyncio.wait_for(self.ws.close(), timeout=1.0)
            except Exception:
                pass
            self.ws = None
        self.backend = "none"
        self.opus_writer = None
        self.opus_reader = None
        emit({"event": "status", "status": "stopped"})

    async def start(self, req: Dict[str, Any]) -> None:
        await self.stop()
        wanted = str(req.get("backend") or "gemini_live").strip().lower()
        allow_cloud_fallback = bool(req.get("allow_cloud_fallback", True))
        if wanted == "personaplex":
            p_url = str(req.get("personaplex_url") or "wss://127.0.0.1:8998/api/chat").strip()
            try:
                await self._start_personaplex(p_url)
                return
            except Exception as e:
                if not allow_cloud_fallback:
                    emit({"event": "error", "message": f"PersonaPlex unavailable (cloud fallback disabled): {e}"})
                    emit({"event": "disconnected", "reason": "personaplex_unavailable_offline"})
                    return
                emit({
                    "event": "status",
                    "status": f"personaplex_unreachable_fallback_gemini_live: {e}",
                })
                # Clean fallback to Gemini Live so user still gets working full-duplex!

        await self._start_gemini_live(req)

    async def _start_personaplex(self, ws_url: str) -> None:
        if sphn is None:
            raise RuntimeError("sphn (libopus) not installed on native Windows; run PersonaPlex under WSL2/Linux or use gemini_live")
        ssl_ctx = None
        parsed_ws = urllib.parse.urlparse(ws_url)
        if parsed_ws.scheme == "wss" and (parsed_ws.hostname or "").lower() in ("127.0.0.1", "localhost", "::1"):
            ssl_ctx = ssl.create_default_context()
            ssl_ctx.check_hostname = False
            ssl_ctx.verify_mode = ssl.CERT_NONE
        self.ws = await asyncio.wait_for(
            websockets.connect(ws_url, ssl=ssl_ctx, max_size=8 * 1024 * 1024),
            timeout=3.5,
        )
        self.opus_writer = sphn.OpusStreamWriter(24000)
        self.opus_reader = sphn.OpusStreamReader(24000)
        self.backend = "personaplex"
        self.model = "nvidia/personaplex-7b-v1"
        self.interaction_id = "personaplex-local"
        self.running = True
        emit({"event": "ready", "backend": "personaplex", "model": self.model, "interaction_id": self.interaction_id})
        self.recv_task = asyncio.create_task(self._personaplex_recv_loop())
        self.audio_tx_task = asyncio.create_task(self._audio_tx_loop())

    async def _personaplex_recv_loop(self) -> None:
        try:
            async for msg in self.ws:
                if isinstance(msg, bytes) and len(msg) > 0:
                    kind = msg[0]
                    payload = msg[1:]
                    if kind == 0x00:
                        emit({"event": "status", "status": "personaplex_handshake_ok"})
                    elif kind == 0x01 and payload and self.opus_reader is not None:
                        self.opus_reader.append_bytes(payload)
                        pcm = self.opus_reader.read_pcm()
                        if pcm is not None and len(pcm) > 0:
                            pcm16 = np.clip(pcm, -1.0, 1.0)
                            raw24 = (pcm16 * 32767.0).astype("<i2").tobytes()
                            emit({"event": "audio_out", "pcm24_b64": base64.b64encode(raw24).decode("ascii")})
                    elif kind == 0x02 and payload:
                        emit({
                            "event": "transcript",
                            "source": "model",
                            "text": payload.decode("utf-8", errors="replace"),
                            "final": False,
                        })
        except asyncio.CancelledError:
            pass
        except Exception as e:
            emit({"event": "error", "message": f"PersonaPlex WS closed: {e}"})
        finally:
            self.running = False
            emit({"event": "disconnected", "reason": "personaplex_closed"})

    async def _start_gemini_live(self, req: Dict[str, Any]) -> None:
        api_key = os.environ.get("GEMINI_API_KEY", "").strip()
        if not api_key:
            emit({"event": "error", "message": "GEMINI_API_KEY missing in duplex worker environment"})
            emit({"event": "disconnected", "reason": "missing_api_key"})
            return
        model = str(req.get("model") or "gemini-live-1").strip()
        voice = str(req.get("voice") or "Fola").strip()
        lang = str(req.get("lang") or "en-US").strip()
        sys_inst = str(req.get("system_instruction") or "").strip()
        tools = req.get("tools") or []

        loop = asyncio.get_running_loop()
        iid = await loop.run_in_executor(
            None,
            create_gemini_live_interaction,
            api_key,
            model,
            voice,
            lang,
            sys_inst,
            tools,
        )
        self.interaction_id = iid
        self.model = model
        self.backend = "gemini_live"
        self.ws = await websockets.connect(
            GEMINI_LIVE_WS,
            additional_headers={"x-goog-api-key": api_key},
            max_size=16 * 1024 * 1024,
        )
        await self.ws.send(json.dumps({
            "event_type": "interaction.connect",
            "id": iid,
        }))
        self.running = True
        self.last_audio_sent = loop.time()
        emit({"event": "ready", "backend": "gemini_live", "model": model, "interaction_id": iid})
        self.recv_task = asyncio.create_task(self._gemini_recv_loop())
        self.audio_tx_task = asyncio.create_task(self._audio_tx_loop())
        self.video_tx_task = asyncio.create_task(self._video_tx_loop())
        if "duplex" in model.lower():
            self.keepalive_task = asyncio.create_task(self._duplex_keepalive_loop())

    async def _video_tx_loop(self) -> None:
        try:
            while self.running and self.ws is not None:
                jpeg_b64 = await self.video_queue.get()
                if not self.running or self.ws is None:
                    break
                try:
                    await self.send_image(jpeg_b64)
                except Exception as e:
                    emit({"event": "status", "status": f"video_frame_dropped: {e}"})
        except asyncio.CancelledError:
            pass

    async def _audio_tx_loop(self) -> None:
        try:
            while self.running and self.ws is not None:
                pcm16_b64 = await self.audio_queue.get()
                if not self.running or self.ws is None:
                    break
                await self._send_audio_now(pcm16_b64)
        except asyncio.CancelledError:
            pass
        except Exception as e:
            emit({"event": "error", "message": f"Duplex audio TX failed: {e}"})
            self.running = False
            emit({"event": "disconnected", "reason": "audio_tx_error"})

    async def _duplex_keepalive_loop(self) -> None:
        # Per Gemini Live Duplex 1 spec: continuously send 16 kHz zero-PCM every ~200 ms during pauses
        loop = asyncio.get_running_loop()
        try:
            while self.running and self.ws is not None:
                await asyncio.sleep(0.20)
                if loop.time() - self.last_audio_sent >= 0.19:
                    await self.ws.send(json.dumps({
                        "event_type": "input.audio.append",
                        "data": ZERO_PCM_16K_200MS_B64,
                    }))
                    self.last_audio_sent = loop.time()
        except asyncio.CancelledError:
            pass
        except Exception as e:
            emit({"event": "error", "message": f"Duplex keepalive stopped: {e}"})
            self.running = False

    async def _gemini_recv_loop(self) -> None:
        try:
            async for raw in self.ws:
                if isinstance(raw, bytes):
                    raw = raw.decode("utf-8", errors="replace")
                if not isinstance(raw, str):
                    continue
                msg = json.loads(raw)
                items = msg.get("events") if isinstance(msg.get("events"), list) else [msg]
                for ev in items:
                    if not isinstance(ev, dict):
                        continue
                    etype = ev.get("event_type", "")
                    if etype == "output.audio.append":
                        data = ev.get("data", "")
                        if data:
                            emit({"event": "audio_out", "pcm24_b64": data})
                    elif etype in ("output.transcript.delta", "output.transcript.stop"):
                        txt = ev.get("text", "")
                        src = ev.get("source", "model")
                        is_final = etype == "output.transcript.stop" or ev.get("transcription_type") == "final"
                        if txt or is_final:
                            emit({"event": "transcript", "source": src, "text": txt, "final": is_final})
                    elif etype == "step.delta":
                        delta = ev.get("delta") or {}
                        dtype = delta.get("type", "")
                        if dtype == "audio" and delta.get("data"):
                            emit({"event": "audio_out", "pcm24_b64": delta["data"]})
                        elif dtype == "text" and delta.get("text"):
                            emit({"event": "transcript", "source": "model", "text": delta["text"], "final": False})
                    elif etype == "output.interrupted":
                        emit({"event": "interrupted"})
                    elif etype == "function_call":
                        emit({
                            "event": "function_call",
                            "call_id": ev.get("call_id", ""),
                            "name": ev.get("name", ""),
                            "arguments": ev.get("arguments") or {},
                        })
                    elif etype == "interaction.status_update":
                        emit({"event": "status", "status": ev.get("status", "idle")})
                    elif etype == "error":
                        emit({"event": "error", "message": json.dumps(ev.get("error", ev))})
        except asyncio.CancelledError:
            pass
        except Exception as e:
            emit({"event": "error", "message": f"Gemini Live WS closed: {e}"})
        finally:
            self.running = False
            emit({"event": "disconnected", "reason": "gemini_live_closed"})

    def enqueue_audio(self, pcm16_b64: str) -> None:
        if not self.running or self.ws is None or not pcm16_b64:
            return
        if self.audio_queue.full():
            try:
                self.audio_queue.get_nowait()  # Drop oldest frame on WS backpressure so stdin never stalls!
            except Exception:
                pass
        try:
            self.audio_queue.put_nowait(pcm16_b64)
        except Exception:
            pass

    async def _send_audio_now(self, pcm16_b64: str) -> None:
        if not self.running or self.ws is None or not pcm16_b64:
            return
        if self.backend == "gemini_live":
            await asyncio.wait_for(
                self.ws.send(json.dumps({
                    "event_type": "input.audio.append",
                    "data": pcm16_b64,
                })),
                timeout=3.0,
            )
            self.last_audio_sent = asyncio.get_running_loop().time()
        elif self.backend == "personaplex" and self.opus_writer is not None:
            raw16 = base64.b64decode(pcm16_b64)
            pcm16 = np.frombuffer(raw16, dtype="<i2").astype(np.float32) / 32768.0
            if len(pcm16) > 0:
                # Upsample 16 kHz -> 24 kHz for PersonaPlex Mimi/Opus input
                x_old = np.linspace(0.0, 1.0, len(pcm16), endpoint=False)
                x_new = np.linspace(0.0, 1.0, int(len(pcm16) * 3 // 2), endpoint=False)
                pcm24 = np.interp(x_new, x_old, pcm16).astype(np.float32)
                self.opus_writer.append_pcm(pcm24)
                opus_bytes = self.opus_writer.read_bytes()
                if opus_bytes:
                    await asyncio.wait_for(self.ws.send(b"\x01" + opus_bytes), timeout=3.0)

    async def send_text(self, text: str, immediate: bool = True) -> None:
        if not self.running or self.ws is None or not text.strip():
            return
        if self.backend == "gemini_live":
            if "duplex" in self.model.lower():
                emit({"event": "status", "status": "duplex_model_voice_only_text_fallback"})
                return
            await asyncio.wait_for(
                self.ws.send(json.dumps({
                    "event_type": "input",
                    "content": [{"type": "text", "text": text.strip()}],
                    "mode": "immediate" if immediate else "queue",
                })),
                timeout=3.0,
            )

    def enqueue_image(self, jpeg_b64: str) -> None:
        if not self.running or self.ws is None or self.backend != "gemini_live" or not jpeg_b64:
            return
        if self.video_queue.full():
            try:
                self.video_queue.get_nowait()  # Drop stale screen frame on WS backpressure so stdin never stalls!
            except Exception:
                pass
        try:
            self.video_queue.put_nowait(jpeg_b64)
        except Exception:
            pass

    async def send_image(self, jpeg_b64: str) -> None:
        if not self.running or self.ws is None or self.backend != "gemini_live" or not jpeg_b64:
            return
        # Live Interactions WebSocket wire event for continuous 1 FPS screen/camera frames
        # (supported on BOTH `gemini-live-1` and `gemini-live-duplex-1`!).
        await asyncio.wait_for(
            self.ws.send(json.dumps({
                "event_type": "input.video.append",
                "data": jpeg_b64,
                "mime_type": "image/jpeg",
            })),
            timeout=2.5,
        )

    async def send_tool_result(self, call_id: str, name: str, result: str, is_error: bool = False) -> None:
        if not self.running or self.ws is None or self.backend != "gemini_live":
            return
        await asyncio.wait_for(
            self.ws.send(json.dumps({
                "event_type": "function_result",
                "call_id": call_id,
                "name": name,
                "is_error": is_error,
                "result": result,
            })),
            timeout=3.0,
        )


async def main() -> None:
    session = DuplexSession()
    loop = asyncio.get_running_loop()
    emit({"event": "boot", "ok": True, "backends": ["gemini_live", "personaplex"]})

    while True:
        line = await loop.run_in_executor(None, sys.stdin.readline)
        if not line:
            break
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except Exception as e:
            emit({"event": "error", "message": f"bad json: {e}"})
            continue
        cmd = req.get("cmd", "")
        try:
            if cmd == "ping":
                emit({"event": "pong", "running": session.running, "backend": session.backend, "model": session.model})
            elif cmd == "start":
                await session.start(req)
            elif cmd == "audio":
                session.enqueue_audio(req.get("pcm16_b64", ""))
            elif cmd == "image":
                session.enqueue_image(req.get("jpeg_b64", ""))
            elif cmd == "text":
                await session.send_text(req.get("text", ""), bool(req.get("immediate", True)))
            elif cmd == "tool_result":
                await session.send_tool_result(
                    req.get("call_id", ""),
                    req.get("name", ""),
                    str(req.get("result", "")),
                    bool(req.get("is_error", False)),
                )
            elif cmd == "stop":
                await session.stop()
        except Exception as e:
            emit({"event": "error", "message": str(e)})
            if cmd == "start":
                emit({"event": "disconnected", "reason": str(e)})

    await session.stop()


if __name__ == "__main__":
    asyncio.run(main())
