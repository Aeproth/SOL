use anyhow::Result;
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum CommandSafety {
    SafeReadOnly,
    RequiresConfirmation,
    BlockedDestructive,
}

/// Command Guard (#461): instant classification before executing terminal commands
pub fn classify_command_safety(cmd: &str) -> CommandSafety {
    let low = cmd.trim().to_lowercase();
    let blocked = [
        "rm -rf /", "format ", "del /s /q c:\\", "rd /s /q c:\\", "reg delete hklm",
        "bcdedit", "diskpart", "cipher /w", "shutdown /p",
    ];
    if blocked.iter().any(|b| low.contains(b)) {
        return CommandSafety::BlockedDestructive;
    }
    let risky = [
        "rm ", "del ", "remove-item", "mv ", "move-item", "git push", "git reset --hard",
        "winget uninstall", "reg add", "set-executionpolicy", "kill ", "stop-process",
    ];
    if risky.iter().any(|r| low.contains(r)) {
        return CommandSafety::RequiresConfirmation;
    }
    CommandSafety::SafeReadOnly
}

/// `rtk`-inspired Terminal Output Token Denoiser (#313, #458):
/// Strips ANSI CSI/OSC escape codes, progress bars, duplicate lines, and trims bloat to error + key lines.
pub fn compress_terminal_output(raw: &str, max_lines: usize) -> String {
    let osc = Regex::new(r"\x1B\][^\x07\x1B]*(?:\x07|\x1B\\)").unwrap();
    let csi = Regex::new(r"\x1B\[[0-9;?]*[A-Za-z]").unwrap();
    let no_osc = osc.replace_all(raw, "");
    let clean = csi.replace_all(&no_osc, "");
    let mut kept = Vec::new();
    let mut prev = String::new();
    for line in clean.lines() {
        let t = line.trim();
        if t.is_empty() || t == prev || (t.contains("Compiling ") && kept.len() > 20) {
            continue;
        }
        prev = t.to_string();
        kept.push(t.to_string());
    }
    if kept.len() <= max_lines {
        return kept.join("\n");
    }
    let head = max_lines / 3;
    let tail = max_lines - head;
    let mut out = Vec::with_capacity(max_lines + 1);
    out.extend_from_slice(&kept[..head]);
    out.push(format!("... [compressed {} noisy lines] ...", kept.len() - max_lines));
    out.extend_from_slice(&kept[kept.len() - tail..]);
    out.join("\n")
}

/// Run a command inside a genuine Windows ConPTY / Unix Pseudo-Terminal (`portable-pty`, #457) with watchdog timeout (#459)
pub fn run_pty_command(command: &str, timeout: Duration) -> Result<(String, f64)> {
    if classify_command_safety(command) == CommandSafety::BlockedDestructive {
        anyhow::bail!("CommandGuard blocked destructive command: {command}");
    }
    let t0 = Instant::now();
    let pty_system = native_pty_system();
    let pair = pty_system.openpty(PtySize {
        rows: 24,
        cols: 120,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    // Windows ConPTY (`PSEUDOCONSOLE_INHERIT_CURSOR`) sends `\x1b[6n` and blocks child startup
    // until the PTY master responds with a valid cursor position report (`\x1b[1;1R`)!
    let mut writer = pair.master.take_writer()?;
    let _ = writer.write_all(b"\x1b[1;1R");
    let _ = writer.flush();

    let mut cmd = CommandBuilder::new("cmd.exe");
    cmd.args(["/C", command]);
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader()?;
    let handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    while t0.elapsed() < timeout {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    drop(writer);
    drop(pair.master);

    let raw = handle.join().unwrap_or_default();
    let compressed = compress_terminal_output(&raw, 40);
    Ok((compressed, t0.elapsed().as_secs_f64() * 1000.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conpty_executes_command_and_blocks_destructive() {
        assert_eq!(classify_command_safety("rm -rf /"), CommandSafety::BlockedDestructive);
        let (out, ms) = run_pty_command("echo SOL_PTY_OK", Duration::from_secs(5)).unwrap();
        assert!(out.contains("SOL_PTY_OK"), "Unexpected ConPTY output: '{out}' ({ms:.1} ms)");
    }
}
