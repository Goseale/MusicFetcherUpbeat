mod api;
mod app;
mod audio;
mod config;
mod ffmpeg;
mod library;
mod lyrics;
mod output;
mod picker;
mod ui;
mod update;

use std::io;
use std::process::{Command, ExitCode};
use std::time::Duration;

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind, MouseButton, MouseEventKind};

fn main() -> ExitCode {
    let mut terminal = ratatui::init();
    let _ = crossterm::execute!(io::stdout(), crossterm::terminal::SetTitle("Music Fetcher Upbeat"));
    let mut app = app::App::new(config::load());
    let result = run(&mut terminal, &mut app);
    app.shutdown();
    let relaunch = app.relaunch.take();
    drop(app);
    let _ = crossterm::execute!(io::stdout(), DisableMouseCapture);
    ratatui::restore();
    if let (Ok(()), Some(exe)) = (&result, relaunch) {
        // The new exe runs in this console; waiting keeps the terminal tab open.
        return match Command::new(&exe).args(std::env::args_os().skip(1)).status() {
            Ok(status) if status.success() => ExitCode::SUCCESS,
            Ok(_) => ExitCode::FAILURE,
            Err(e) => {
                eprintln!("Music Fetcher Upbeat was updated but could not restart ({e}). Open it again.");
                ExitCode::FAILURE
            }
        };
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Music Fetcher Upbeat stopped: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut app::App) -> io::Result<()> {
    let mut mouse = false;
    while !app.quit {
        app.drain_events();
        if app.wants_mouse() != mouse {
            mouse = !mouse;
            if mouse {
                crossterm::execute!(io::stdout(), EnableMouseCapture)?;
            } else {
                crossterm::execute!(io::stdout(), DisableMouseCapture)?;
            }
        }
        if std::mem::take(&mut app.repaint) {
            terminal.clear()?;
        }
        terminal.draw(|frame| ui::draw(frame, app))?;
        // Handle everything already queued before drawing again, so a paste
        // that arrives as a burst of key presses does not redraw per character.
        let mut wait = Duration::from_millis(33);
        while !app.quit && event::poll(wait)? {
            wait = Duration::ZERO;
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => app.on_key(key),
                Event::Paste(text) => app.on_paste(&text),
                Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                    let size = terminal.size()?;
                    app.on_click(mouse.column, mouse.row, ratatui::layout::Rect::new(0, 0, size.width, size.height));
                }
                _ => {}
            }
        }
    }
    Ok(())
}
