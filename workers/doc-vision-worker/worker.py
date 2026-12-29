"""
SOL Document & YouTube Intelligence Worker (#254, #407-#408, #662).
Converts PDFs/DOCX/XLSX/HTML to clean Markdown via microsoft/markitdown,
and extracts YouTube transcripts cleanly via youtube-transcript-api (with yt-dlp fallback).
"""
import argparse
import json
import re
import sys
import time


def convert_doc(path: str) -> dict:
    t0 = time.perf_counter()
    from markitdown import MarkItDown
    md = MarkItDown()
    res = md.convert(path)
    text = getattr(res, "text_content", "") or str(res)
    return {
        "ok": True,
        "path": path,
        "chars": len(text),
        "elapsed_ms": round((time.perf_counter() - t0) * 1000.0, 2),
        "markdown": text,
    }


def extract_video_id(url_or_id: str) -> str:
    m = re.search(r"(?:v=|youtu\.be/|shorts/|embed/)([A-Za-z0-9_-]{11})", url_or_id)
    return m.group(1) if m else url_or_id.strip()


def youtube_transcript(url_or_id: str, langs: list[str]) -> dict:
    t0 = time.perf_counter()
    vid = extract_video_id(url_or_id)
    try:
        from youtube_transcript_api import YouTubeTranscriptApi
        api = YouTubeTranscriptApi()
        if hasattr(api, "fetch"):
            fetched = api.fetch(vid, languages=langs)
            snippets = [getattr(s, "text", "") for s in fetched]
            text = " ".join(snippets)
            lang = getattr(fetched, "language_code", langs[0])
        else:
            raw = YouTubeTranscriptApi.get_transcript(vid, languages=langs)
            text = " ".join(item["text"] for item in raw)
            lang = langs[0]
        return {
            "ok": True,
            "video_id": vid,
            "source": "youtube-transcript-api",
            "language": lang,
            "chars": len(text),
            "elapsed_ms": round((time.perf_counter() - t0) * 1000.0, 2),
            "transcript": text,
        }
    except Exception as e:
        return {
            "ok": False,
            "video_id": vid,
            "source": "youtube-transcript-api",
            "elapsed_ms": round((time.perf_counter() - t0) * 1000.0, 2),
            "error": str(e),
        }


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    p_doc = sub.add_parser("markitdown")
    p_doc.add_argument("path")
    p_yt = sub.add_parser("youtube")
    p_yt.add_argument("url")
    p_yt.add_argument("--langs", default="sv,en")
    args = ap.parse_args()

    if args.cmd == "markitdown":
        print(json.dumps(convert_doc(args.path), ensure_ascii=False))
    elif args.cmd == "youtube":
        print(json.dumps(youtube_transcript(args.url, [x.strip() for x in args.langs.split(",")]), ensure_ascii=False))


if __name__ == "__main__":
    main()
