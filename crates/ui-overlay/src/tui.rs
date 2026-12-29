use anyhow::Result;
use crossterm::event::{self, Event, KeyCode};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::ExecutableCommand;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Terminal;
use std::io::stdout;
use std::time::Duration;

/// Lightweight Retro-Minimalist Terminal TUI (`ratatui`, ~0 MB GPU VRAM, #456)
pub fn launch_sol_tui(summary_lines: Vec<String>) -> Result<()> {
    enable_raw_mode()?;
    stdout().execute(EnterAlternateScreen)?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout());
    let mut terminal = Terminal::new(backend)?;

    loop {
        terminal.draw(|f| {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .margin(1)
                .constraints([Constraint::Length(3), Constraint::Min(6), Constraint::Length(3)])
                .split(f.area());

            let header = Paragraph::new(" SOL-OS · Minimalist Control Deck (press 'q' to exit) ")
                .style(Style::default().fg(Color::White).add_modifier(Modifier::BOLD))
                .block(Block::default().borders(Borders::ALL).title("SOL"));
            f.render_widget(header, chunks[0]);

            let body = Paragraph::new(summary_lines.join("\n"))
                .style(Style::default().fg(Color::Gray))
                .block(Block::default().borders(Borders::ALL).title("Live Telemetry & Hardware"));
            f.render_widget(body, chunks[1]);

            let footer = Paragraph::new(" Local-First Rust · RTX 3060 Ti 8GB VRAM Guard · iceoryx2 · Mobile PWA :8080 ")
                .style(Style::default().fg(Color::DarkGray))
                .block(Block::default().borders(Borders::ALL));
            f.render_widget(footer, chunks[2]);
        })?;

        if event::poll(Duration::from_millis(120))? {
            if let Event::Key(k) = event::read()? {
                if k.code == KeyCode::Char('q') || k.code == KeyCode::Esc {
                    break;
                }
            }
        }
    }

    disable_raw_mode()?;
    stdout().execute(LeaveAlternateScreen)?;
    Ok(())
}
