use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarkItDownResult {
    pub ok: bool,
    pub chars: usize,
    pub elapsed_ms: f64,
    pub markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct YoutubeTranscriptResult {
    pub ok: bool,
    pub video_id: String,
    pub source: String,
    pub elapsed_ms: f64,
    #[serde(default)]
    pub transcript: String,
    #[serde(default)]
    pub error: String,
}

pub const MAX_DOC_BYTES: u64 = 25 * 1024 * 1024; // 25 MiB safety cap for 16 GB RAM host

/// Pure-Rust zero-VRAM document-to-Markdown converter powered by `firecrawl/anydoc` (~4.7 ms, 14+ formats:
/// PDF, DOCX, PPTX, XLSX, ODT, RTF, EPUB, CSV, HTML) with direct UTF-8 fast-path for plain text/code files!
pub fn read_document_markdown(file_path: &Path, max_chars: usize) -> Result<MarkItDownResult> {
    let t0 = Instant::now();
    anyhow::ensure!(file_path.is_file(), "Filen finns inte: {}", file_path.display());
    let file_size = std::fs::metadata(file_path)
        .with_context(|| format!("Kunde inte läsa metadata för '{}'", file_path.display()))?
        .len();
    anyhow::ensure!(
        file_size <= MAX_DOC_BYTES,
        "Filen '{}' är för stor ({:.1} MiB > max 25 MiB)",
        file_path.display(),
        file_size as f64 / (1024.0 * 1024.0)
    );
    let ext = file_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let raw_md = if matches!(
        ext.as_str(),
        "md" | "txt" | "rs" | "toml" | "json" | "yaml" | "yml" | "py" | "java" | "sql" | "js" | "ts" | "log"
    ) {
        std::fs::read_to_string(file_path)
            .with_context(|| format!("Kunde inte läsa textfil: {}", file_path.display()))?
    } else {
        anydoc::to_markdown(file_path)
            .map_err(|e| anyhow::anyhow!("anydoc kunde inte läsa '{}': {e}", file_path.display()))?
    };

    let truncated: String = if max_chars > 0 {
        raw_md.chars().take(max_chars).collect()
    } else {
        raw_md
    };
    let chars = truncated.chars().count();
    Ok(MarkItDownResult {
        ok: true,
        chars,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        markdown: truncated,
    })
}

/// Bridge to pure-Rust `anydoc` (documents, 0 VRAM) + isolated `doc-vision-worker` (YouTube transcripts)
pub struct DocYoutubeWorker {
    python: PathBuf,
    script: PathBuf,
}

impl DocYoutubeWorker {
    pub fn new(workspace_root: &Path) -> Self {
        let dir = workspace_root.join("workers").join("doc-vision-worker");
        Self {
            python: dir.join(".venv").join("Scripts").join("python.exe"),
            script: dir.join("worker.py"),
        }
    }

    pub fn convert_to_markdown(&self, file_path: &Path) -> Result<MarkItDownResult> {
        let file_size = std::fs::metadata(file_path)
            .with_context(|| format!("Kunde inte läsa metadata för '{}'", file_path.display()))?
            .len();
        anyhow::ensure!(
            file_size <= MAX_DOC_BYTES,
            "Filen '{}' är för stor ({:.1} MiB > max 25 MiB)",
            file_path.display(),
            file_size as f64 / (1024.0 * 1024.0)
        );
        // Pure-Rust `anydoc` primary (<10 ms, 0 subprocess overhead!); fallback to Python markitdown only on exotic formats
        if let Ok(fast) = read_document_markdown(file_path, 0) {
            return Ok(fast);
        }
        let out = Command::new(&self.python)
            .arg(&self.script)
            .args(["markitdown", &file_path.to_string_lossy()])
            .output()
            .context("Failed executing doc-vision-worker markitdown")?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout.lines().rev().find(|l| l.trim().starts_with('{')).unwrap_or("{}");
        let res: MarkItDownResult = serde_json::from_str(line)
            .with_context(|| format!("Invalid markitdown JSON: {stdout}"))?;
        Ok(res)
    }

    pub fn fetch_youtube_transcript(&self, url: &str) -> Result<YoutubeTranscriptResult> {
        let out = Command::new(&self.python)
            .arg(&self.script)
            .args(["youtube", url, "--langs", "sv,en"])
            .output()
            .context("Failed executing doc-vision-worker youtube")?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout.lines().rev().find(|l| l.trim().starts_with('{')).unwrap_or("{}");
        let res: YoutubeTranscriptResult = serde_json::from_str(line)
            .with_context(|| format!("Invalid youtube JSON: {stdout}"))?;
        Ok(res)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anydoc_reads_csv_and_markdown_in_pure_rust() {
        let tmp = std::env::temp_dir().join(format!(
            "sol_anydoc_test_{}.csv",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(1)
        ));
        std::fs::write(&tmp, "Stad,Temp\nYstad,12\nMalmö,11\n").unwrap();
        let res = read_document_markdown(&tmp, 2000).unwrap();
        assert!(res.ok);
        assert!(res.markdown.contains("Ystad"));
        assert!(res.markdown.contains("Malmö"));
        let _ = std::fs::remove_file(&tmp);
    }
}
