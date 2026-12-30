//! Zero-VRAM Native Windows Screen OCR (`Windows.Media.Ocr`)
//! Extracts exact on-screen text lines and word bounding boxes in real desktop pixel coordinates
//! in ~35-70 ms using 0 MiB GPU VRAM — making SOL see inside 3D games (CS2, Marvel Rivals),
//! PDFs, canvas apps, and dialogs where Windows UIA sees only a bare window!

use crate::display::{
    active_window_context, click_at, enumerate_monitors, enumerate_visible_windows,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Instant;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrWordBox {
    pub text: String,
    /// Center X in real Windows virtual-desktop coordinates (works across dual monitors!)
    pub x: i32,
    /// Center Y in real Windows virtual-desktop coordinates
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Source `OcrLine` index so multi-word phrase matching NEVER bridges unrelated columns!
    #[serde(default)]
    pub line_index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrScreenReport {
    pub monitor_label: String,
    pub width: i32,
    pub height: i32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub elapsed_ms: f64,
    pub lines: Vec<String>,
    pub words: Vec<OcrWordBox>,
}

impl OcrScreenReport {
    pub fn format_compact(&self, max_chars: usize) -> String {
        let mut out = format!(
            "Windows OCR ({}, {:.0} ms, {} rader, {} ord):\n",
            self.monitor_label,
            self.elapsed_ms,
            self.lines.len(),
            self.words.len()
        );
        for line in &self.lines {
            let clean = line.trim();
            if clean.is_empty() {
                continue;
            }
            if out.len() + clean.len() + 2 > max_chars {
                break;
            }
            out.push_str(clean);
            out.push('\n');
        }
        out
    }
}

fn password_manager_visible() -> bool {
    let is_pw = |t: &str| {
        let l = t.to_lowercase();
        l.contains("1password")
            || l.contains("bitwarden")
            || l.contains("keepass")
            || l.contains("lastpass")
            || l.contains("dashlane")
            || l.contains("proton pass")
            || l.contains("windows security")
            || l.contains("bankid")
            || l.contains("sign in")
            || l.contains("log in")
            || l.contains("logga in")
            || l.contains("lösenord")
            || l.contains("password")
    };
    is_pw(&active_window_context().title)
        || enumerate_visible_windows().iter().any(|w| is_pw(&w.title))
}

/// Captures the requested monitor (`0`=active monitor, `1`=primary, `2`=secondary) into BGRA8
/// and runs OS-native `Windows.Media.Ocr` with 0 MiB GPU VRAM! Enforces fail-closed UIA password guard.
pub fn ocr_screen_zero_vram(screen: usize) -> Result<OcrScreenReport> {
    ocr_screen_zero_vram_checked(screen, false)
}

/// Same as `ocr_screen_zero_vram`, allowing callers that ALREADY completed a clean UIA scan on the
/// current foreground window (`!has_password_field && !fell_back_to_visual`) to avoid redundant double-UIA.
pub fn ocr_screen_zero_vram_checked(
    screen: usize,
    uia_already_verified_clean: bool,
) -> Result<OcrScreenReport> {
    anyhow::ensure!(
        !password_manager_visible(),
        "OCR blockerad: lösenordshanterare, inloggning eller lösenordsfält är synligt på skärmen."
    );
    if !uia_already_verified_clean {
        match crate::uia_sta::scan_foreground_quick(4, 24) {
            Ok(s) if !s.fell_back_to_visual && !s.has_password_field => {}
            _ => anyhow::bail!(
                "OCR blockerad (fail-closed): lösenordsfält upptäckt eller opålitlig UIA-skanning."
            ),
        }
    }
    let t0 = Instant::now();
    let mons = enumerate_monitors();
    let mut ordered = mons.clone();
    ordered.sort_by_key(|m| if m.is_primary { 0 } else { 1 });

    let mon = match screen {
        1 => ordered.first().cloned(),
        2 => ordered.get(1).cloned().or_else(|| ordered.first().cloned()),
        _ => {
            let fg = active_window_context();
            let fg_win = enumerate_visible_windows().into_iter().find(|w| w.hwnd == fg.hwnd);
            if let Some(w) = fg_win {
                let cx = w.x + w.width / 2;
                let cy = w.y + w.height / 2;
                ordered
                    .iter()
                    .find(|m| cx >= m.x && cx < m.x + m.width && cy >= m.y && cy < m.y + m.height)
                    .cloned()
                    .or_else(|| ordered.first().cloned())
            } else {
                ordered.first().cloned()
            }
        }
    }
    .context("Ingen skärm hittades för OCR")?;

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096) as i32;
    let w = mon.width.clamp(1, max_dim);
    let h = mon.height.clamp(1, max_dim);
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];

    unsafe {
        let hdc_screen = GetDC(None);
        anyhow::ensure!(!hdc_screen.is_invalid(), "GetDC misslyckades för OCR");
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        if hdc_mem.is_invalid() {
            ReleaseDC(None, hdc_screen);
            anyhow::bail!("CreateCompatibleDC misslyckades för OCR");
        }
        let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
        if hbm.is_invalid() {
            let _ = DeleteDC(hdc_mem);
            ReleaseDC(None, hdc_screen);
            anyhow::bail!("CreateCompatibleBitmap misslyckades för OCR");
        }
        let old = SelectObject(hdc_mem, hbm.into());
        let ok = BitBlt(hdc_mem, 0, 0, w, h, Some(hdc_screen), mon.x, mon.y, SRCCOPY);
        // Deselect `hbm` from `hdc_mem` BEFORE calling GetDIBits (mandatory Win32 GDI contract!)
        SelectObject(hdc_mem, old);
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down BGRA8!
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let scanlines = if ok.is_ok() {
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                h as u32,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(None, hdc_screen);
        ok.context("BitBlt skärmfångst för OCR misslyckades")?;
        anyhow::ensure!(scanlines > 0, "GetDIBits returnerade 0 skanningslinjer för OCR");
    }

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| anyhow::anyhow!("Windows OcrEngine kunde inte startas: {e}"))?;
    let writer = DataWriter::new().map_err(|e| anyhow::anyhow!("DataWriter error: {e}"))?;
    writer
        .WriteBytes(&bgra)
        .map_err(|e| anyhow::anyhow!("DataWriter::WriteBytes error: {e}"))?;
    let ibuf = writer
        .DetachBuffer()
        .map_err(|e| anyhow::anyhow!("DataWriter::DetachBuffer error: {e}"))?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&ibuf, BitmapPixelFormat::Bgra8, w, h)
        .map_err(|e| anyhow::anyhow!("SoftwareBitmap::CreateCopyFromBuffer error: {e}"))?;

    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| anyhow::anyhow!("OcrEngine::RecognizeAsync error: {e}"))?
        .join()
        .map_err(|e| anyhow::anyhow!("OcrEngine::RecognizeAsync join error: {e}"))?;

    let mut lines = Vec::new();
    let mut words = Vec::new();
    if let Ok(ocr_lines) = result.Lines() {
        for (line_idx, line) in ocr_lines.into_iter().enumerate() {
            if let Ok(txt) = line.Text() {
                let s = txt.to_string_lossy();
                if !s.trim().is_empty() {
                    lines.push(s);
                }
            }
            if let Ok(ocr_words) = line.Words() {
                for word in ocr_words {
                    if let (Ok(wt), Ok(rc)) = (word.Text(), word.BoundingRect()) {
                        let txt = wt.to_string_lossy();
                        if !txt.trim().is_empty() && rc.Width > 0.0 && rc.Height > 0.0 {
                            let ww = rc.Width.round() as i32;
                            let wh = rc.Height.round() as i32;
                            words.push(OcrWordBox {
                                text: txt,
                                x: mon.x + (rc.X + rc.Width * 0.5).round() as i32,
                                y: mon.y + (rc.Y + rc.Height * 0.5).round() as i32,
                                width: ww,
                                height: wh,
                                line_index: line_idx,
                            });
                        }
                    }
                }
            }
        }
    }

    Ok(OcrScreenReport {
        monitor_label: format!(
            "Skärm {}{}",
            if mon.is_primary { 1 } else { 2 },
            if mon.is_primary { " (primär)" } else { "" }
        ),
        width: w,
        height: h,
        offset_x: mon.x,
        offset_y: mon.y,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        lines,
        words,
    })
}

/// Finds exact pixel `(x, y)` center for a single word or multi-word phrase inside an `OcrScreenReport`.
pub fn find_ocr_target(report: &OcrScreenReport, query: &str) -> Option<(i32, i32, String)> {
    let q_tokens: Vec<String> = query
        .trim()
        .to_lowercase()
        .split_whitespace()
        .map(|s| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>())
        .filter(|s| !s.is_empty())
        .collect();
    if q_tokens.is_empty() {
        return None;
    }

    // 1. Multi-word consecutive phrase match on the SAME OCR line AND contiguous horizontally!
    if q_tokens.len() > 1 && report.words.len() >= q_tokens.len() {
        for win in report.words.windows(q_tokens.len()) {
            let same_contiguous_line = win.windows(2).all(|p| {
                let h = p[0].height.max(p[1].height).max(24);
                let left_edge_next = p[1].x - p[1].width / 2;
                let right_edge_prev = p[0].x + p[0].width / 2;
                let horiz_gap = left_edge_next - right_edge_prev;
                p[0].line_index == p[1].line_index
                    && (p[0].y - p[1].y).abs() <= h
                    && horiz_gap >= -h
                    && horiz_gap <= h * 4
            });
            if same_contiguous_line
                && win.iter().zip(q_tokens.iter()).all(|(w, qt)| {
                    let wt: String = w.text.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
                    wt == *qt || (qt.len() >= 4 && wt.contains(qt.as_str()))
                })
            {
                let cx = win.iter().map(|w| w.x).sum::<i32>() / win.len() as i32;
                let cy = win.iter().map(|w| w.y).sum::<i32>() / win.len() as i32;
                let label = win.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
                return Some((cx, cy, label));
            }
        }
    }

    // 2. Exact joined word match (handles e.g. "Play Game" rendered as "PlayGame");
    //    NEVER fall back to clicking just the first word of a multi-word query (e.g. "Delete Draft" -> "Delete All")!
    let q_flat = q_tokens.join("");
    if let Some(w) = report.words.iter().find(|w| {
        let wt: String = w.text.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
        wt == q_flat || (q_tokens.len() == 1 && wt == q_tokens[0])
    }) {
        return Some((w.x, w.y, w.text.clone()));
    }

    // 3. Single-word substring match ONLY when query has 1 token with len >= 3!
    if q_tokens.len() == 1
        && q_tokens[0].len() >= 3
        && let Some(w) = report
            .words
            .iter()
            .filter(|w| w.text.to_lowercase().contains(&q_tokens[0]))
            .min_by_key(|w| w.text.len())
    {
        return Some((w.x, w.y, w.text.clone()));
    }

    None
}

/// Runs 0-VRAM Windows OCR on the chosen screen and clicks the exact matched text button/label!
pub fn click_ocr_text(query: &str, screen: usize, double_click: bool) -> Result<String> {
    let report = ocr_screen_zero_vram(screen)?;
    let Some((cx, cy, matched)) = find_ocr_target(&report, query) else {
        anyhow::bail!(
            "Hittade inte texten '{}' via Windows OCR ({:.0} ms, {} ord skannade)",
            query.trim(),
            report.elapsed_ms,
            report.words.len()
        );
    };
    let _ = click_at(cx, cy, double_click)?;
    Ok(format!(
        "OCR-klickade '{}' @({cx},{cy}) på {} ({:.0} ms, 0 MiB VRAM)",
        matched, report.monitor_label, report.elapsed_ms
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_phrase_and_word_target_matching_works() {
        let rep = OcrScreenReport {
            monitor_label: "Skärm 1".into(),
            width: 2560,
            height: 1440,
            offset_x: 0,
            offset_y: 0,
            elapsed_ms: 42.0,
            lines: vec!["PLAY PRACTICE WITH BOTS".into(), "SETTINGS".into()],
            words: vec![
                OcrWordBox { text: "PLAY".into(), x: 100, y: 200, width: 60, height: 24, line_index: 0 },
                OcrWordBox { text: "PRACTICE".into(), x: 190, y: 200, width: 90, height: 24, line_index: 0 },
                OcrWordBox { text: "WITH".into(), x: 260, y: 200, width: 50, height: 24, line_index: 0 },
                OcrWordBox { text: "BOTS".into(), x: 320, y: 200, width: 55, height: 24, line_index: 0 },
                OcrWordBox { text: "SETTINGS".into(), x: 120, y: 400, width: 85, height: 24, line_index: 1 },
            ],
        };
        let (px, py, lbl) = find_ocr_target(&rep, "Practice with bots").unwrap();
        assert_eq!(lbl, "PRACTICE WITH BOTS");
        assert_eq!(py, 200);
        assert!(px > 200 && px < 300);
        let (sx, sy, slbl) = find_ocr_target(&rep, "settings").unwrap();
        assert_eq!((sx, sy, slbl.as_str()), (120, 400, "SETTINGS"));
        assert!(find_ocr_target(&rep, "nonexistent").is_none());
    }

    #[test]
    fn ocr_multi_word_query_never_falls_back_to_first_word_or_crosses_columns() {
        let rep = OcrScreenReport {
            monitor_label: "Skärm 1".into(),
            width: 1920,
            height: 1080,
            offset_x: 0,
            offset_y: 0,
            elapsed_ms: 30.0,
            lines: vec!["DELETE ALL".into(), "PLAY".into(), "NOW".into()],
            words: vec![
                OcrWordBox { text: "DELETE".into(), x: 100, y: 100, width: 70, height: 24, line_index: 0 },
                OcrWordBox { text: "ALL".into(), x: 180, y: 100, width: 40, height: 24, line_index: 0 },
                OcrWordBox { text: "PLAY".into(), x: 140, y: 200, width: 60, height: 24, line_index: 1 },
                OcrWordBox { text: "NOW".into(), x: 1800, y: 200, width: 55, height: 24, line_index: 2 },
            ],
        };
        assert!(find_ocr_target(&rep, "Delete Draft").is_none());
        assert!(find_ocr_target(&rep, "Delete All").is_some());
        assert!(find_ocr_target(&rep, "Play Now").is_none());

        // Hyphenated and apostrophe labels ("Counter-Strike 2", "Don't Save") normalize symmetrically!
        let punct = OcrScreenReport {
            monitor_label: "Skärm 1".into(),
            width: 1920,
            height: 1080,
            offset_x: 0,
            offset_y: 0,
            elapsed_ms: 25.0,
            lines: vec!["Counter-Strike 2".into(), "Don't Save".into()],
            words: vec![
                OcrWordBox { text: "Counter-Strike".into(), x: 200, y: 120, width: 120, height: 24, line_index: 0 },
                OcrWordBox { text: "2".into(), x: 280, y: 120, width: 18, height: 24, line_index: 0 },
                OcrWordBox { text: "Don't".into(), x: 200, y: 240, width: 60, height: 24, line_index: 1 },
                OcrWordBox { text: "Save".into(), x: 265, y: 240, width: 50, height: 24, line_index: 1 },
            ],
        };
        assert!(find_ocr_target(&punct, "Counter-Strike 2").is_some());
        assert!(find_ocr_target(&punct, "Don't Save").is_some());
    }
}
