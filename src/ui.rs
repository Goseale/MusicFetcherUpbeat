use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::api::Song;
use crate::app::{
    App, DeviceMenu, FfmpegState, Field, Load, LyricsState, NowPlaying, RESULT_COUNT, Save, Screen, UPDATE_CHOICES, UpdateChoice, UpdatePrompt, UpdateState,
};
use crate::ffmpeg::{self, Source};
use crate::library;
use crate::lyrics::Lyrics;
use crate::update;

const ACCENT: Color = Color::Rgb(94, 234, 212);
const DIRTY: Color = Color::Rgb(239, 68, 68);
const CLEAN: Color = Color::Rgb(74, 222, 128);
const OWNED: Color = Color::Rgb(96, 165, 250);
const MUTED: Color = Color::Rgb(115, 115, 130);
const FAINT: Color = Color::Rgb(70, 70, 82);
const TRACK: Color = Color::Rgb(38, 38, 46);
const SELECTED: Color = Color::Rgb(30, 41, 59);
/// Explicit words: yellow until the song reaches them, red after.
const SWEAR_AHEAD: Color = Color::Rgb(250, 204, 21);
const SWEAR_SUNG: Color = DIRTY;
const SWEAR_PAST: Color = Color::Rgb(150, 55, 55);

pub fn draw(frame: &mut Frame, app: &App) {
    match app.screen {
        Screen::Setup => draw_setup(frame, app),
        Screen::Search => draw_search(frame, app),
        Screen::Player => draw_player(frame, app),
    }
    if app.ffmpeg_prompt {
        draw_ffmpeg_prompt(frame, app);
    }
    if let Some(prompt) = &app.update {
        draw_update(frame, prompt);
    }
}

fn draw_ffmpeg_prompt(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let width = area.width.saturating_sub(4).min(76);
    let [_, column, _] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(width), Constraint::Fill(1)]).areas(area);
    let [_, popup, _] = Layout::vertical([Constraint::Fill(1), Constraint::Length(10.min(area.height)), Constraint::Fill(1)]).areas(column);
    frame.render_widget(Clear, popup);
    frame.render_widget(panel("ffmpeg is missing"), popup);
    let inner = popup.inner(ratatui::layout::Margin { horizontal: 2, vertical: 1 });
    let [text, _, action, help] =
        Layout::vertical([Constraint::Length(4), Constraint::Fill(1), Constraint::Length(1), Constraint::Length(1)]).areas(inner);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from("Songs are decoded and converted with ffmpeg, and it was not found."),
            Line::from(Span::styled(
                if ffmpeg::CAN_INSTALL {
                    format!("Download a private copy (about 120 MB) to {}? No admin rights or PATH changes.", ffmpeg::private_path().display())
                } else {
                    "Install it with your package manager (for example: sudo pacman -S ffmpeg), then restart.".to_string()
                },
                Style::new().fg(MUTED),
            )),
        ])
        .wrap(Wrap { trim: true }),
        text,
    );
    let help_line = match &app.ffmpeg {
        _ if !ffmpeg::CAN_INSTALL => {
            frame.render_widget(button("OK", true), Rect { x: action.x + action.width.saturating_sub(8) / 2, width: 8.min(action.width), ..action });
            Span::styled("Esc closes this", Style::new().fg(MUTED))
        }
        FfmpegState::Installing { done, total } => {
            let ratio = total.filter(|t| *t > 0).map_or(0.0, |t| *done as f64 / t as f64);
            let label = format!("Downloading {}", progress_text(*done, *total));
            frame.render_widget(Paragraph::new(progress_bar(action.width, ratio, &label)), action);
            Span::styled("Esc hides this; the download keeps going (see F2).", Style::new().fg(MUTED))
        }
        FfmpegState::Failed(e) => {
            frame.render_widget(Paragraph::new(Span::styled(format!("✗ {e}"), Style::new().fg(DIRTY))).alignment(Alignment::Center), action);
            Span::styled("I try again  ·  Esc not now", Style::new().fg(MUTED))
        }
        _ => {
            let [_, install, _, later, _] = Layout::horizontal([
                Constraint::Fill(1),
                Constraint::Length(14),
                Constraint::Length(2),
                Constraint::Length(11),
                Constraint::Fill(1),
            ])
            .areas(action);
            frame.render_widget(button("Download", true), install);
            frame.render_widget(button("Not now", false), later);
            Span::styled("I download  ·  Esc not now  ·  later from F2 in search", Style::new().fg(MUTED))
        }
    };
    frame.render_widget(Paragraph::new(help_line).alignment(Alignment::Center), help);
}

fn draw_update(frame: &mut Frame, prompt: &UpdatePrompt) {
    let area = frame.area();
    let width = area.width.saturating_sub(4).min(76);
    let text_width = width.saturating_sub(4).max(1) as usize;
    let notes: Vec<Line> = if prompt.update.notes.trim().is_empty() {
        vec![Line::from(Span::styled("No patch notes for this version.", Style::new().fg(MUTED)))]
    } else {
        prompt.update.notes.trim().lines().map(|l| Line::raw(l.to_string())).collect()
    };
    let note_rows: usize = notes.iter().map(|l| l.width().div_ceil(text_width).max(1)).sum();
    let height = (note_rows as u16 + 9).min(area.height.saturating_sub(2)).max(9.min(area.height));
    let [_, column, _] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(width), Constraint::Fill(1)]).areas(area);
    let [_, popup, _] = Layout::vertical([Constraint::Fill(1), Constraint::Length(height), Constraint::Fill(1)]).areas(column);
    frame.render_widget(Clear, popup);
    frame.render_widget(panel("Update available"), popup);

    let inner = popup.inner(ratatui::layout::Margin { horizontal: 2, vertical: 1 });
    let [heading, _, changes, notes_area, _, actions, help] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!("Version {} is out", prompt.update.version_name), Style::new().fg(Color::White).bold()),
            Span::styled(format!("   you have {}", update::VERSION), Style::new().fg(MUTED)),
        ])),
        heading,
    );
    frame.render_widget(Paragraph::new(Span::styled("What's new", Style::new().fg(ACCENT).bold())), changes);
    frame.render_widget(Paragraph::new(notes).wrap(Wrap { trim: false }), notes_area);

    match &prompt.state {
        UpdateState::Downloading { done, total } => {
            let ratio = if *total > 0 { *done as f64 / *total as f64 } else { 0.0 };
            let label = format!("Downloading {}", progress_text(*done, (*total > 0).then_some(*total)));
            frame.render_widget(Paragraph::new(progress_bar(actions.width, ratio, &label)), actions);
        }
        _ => {
            let label = |choice: UpdateChoice| match choice {
                UpdateChoice::Update => "Update now",
                UpdateChoice::Later => "Not now",
                UpdateChoice::Skip => "Skip this version",
            };
            let mut constraints = vec![Constraint::Fill(1)];
            for (i, choice) in UPDATE_CHOICES.iter().enumerate() {
                if i > 0 {
                    constraints.push(Constraint::Length(2));
                }
                constraints.push(Constraint::Length(label(*choice).len() as u16 + 4));
            }
            constraints.push(Constraint::Fill(1));
            let cells = Layout::horizontal(constraints).split(actions);
            for (i, choice) in UPDATE_CHOICES.iter().enumerate() {
                frame.render_widget(button(label(*choice), prompt.focus == *choice), cells[1 + i * 2]);
            }
        }
    }
    let help_line = match &prompt.state {
        UpdateState::Failed(e) => Span::styled(format!("✗ Update failed: {e}"), Style::new().fg(DIRTY)),
        UpdateState::Downloading { .. } => Span::styled("The app restarts by itself when the download is done.", Style::new().fg(MUTED)),
        UpdateState::Prompt => Span::styled("U update  ·  Esc not now  ·  S skip this version  ·  ←→ choose", Style::new().fg(MUTED)),
    };
    frame.render_widget(Paragraph::new(help_line).alignment(Alignment::Center), help);
}

fn panel(title: &str) -> Block<'_> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(FAINT))
        .title(Span::styled(format!(" {title} "), Style::new().fg(ACCENT).bold()))
}

fn badge(text: &str, color: Color) -> Span<'static> {
    Span::styled(format!(" {text} "), Style::new().fg(Color::Black).bg(color).bold())
}

/// Both ratings take the same width so the titles after them line up.
fn rating_badge(song: &Song) -> Span<'static> {
    let style = |color: Color| Style::new().fg(Color::Black).bg(color).bold();
    if song.explicit {
        Span::styled(" EXPLICIT ", style(DIRTY))
    } else {
        Span::styled("  CLEAN   ", style(CLEAN))
    }
}

/// A progress bar whose label switches to dark text over the filled part.
fn progress_bar(width: u16, ratio: f64, label: &str) -> Line<'static> {
    marked_progress_bar(width, ratio, label, &[])
}

/// A progress bar with the cells in `marks` painted red.
fn marked_progress_bar(width: u16, ratio: f64, label: &str, marks: &[usize]) -> Line<'static> {
    let width = width as usize;
    let filled = ((ratio.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    let label: Vec<char> = label.chars().collect();
    let start = width.saturating_sub(label.len()) / 2;
    let on_fill = Style::new().fg(Color::Rgb(15, 23, 42)).bg(ACCENT).bold();
    let on_track = Style::new().fg(Color::White).bg(TRACK).bold();
    let on_mark = Style::new().fg(Color::White).bg(DIRTY).bold();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut run = String::new();
    let mut run_style = on_fill;
    for x in 0..width {
        let style = if marks.contains(&x) {
            on_mark
        } else if x < filled {
            on_fill
        } else {
            on_track
        };
        if style != run_style && !run.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut run), run_style));
        }
        run_style = style;
        run.push(x.checked_sub(start).and_then(|i| label.get(i)).copied().unwrap_or(' '));
    }
    if !run.is_empty() {
        spans.push(Span::styled(run, run_style));
    }
    Line::from(spans)
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

fn progress_text(done: u64, total: Option<u64>) -> String {
    match total {
        Some(total) if total > 0 => format!("{} / {} ({:.0}%)", mb(done), mb(total), done as f64 * 100.0 / total as f64),
        _ => mb(done),
    }
}

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// `flagged`: Deezer marks the song explicit, rather than only its lyrics.
fn save_line(state: &Save, flagged: bool) -> Line<'static> {
    match state {
        Save::ConfirmExplicit if flagged => Line::from(vec![
            badge("EXPLICIT", DIRTY),
            Span::styled(" This is the dirty version. Press D again to download it anyway.", Style::new().fg(DIRTY).bold()),
        ]),
        Save::ConfirmExplicit => Line::from(vec![
            badge("EXPLICIT LYRICS", SWEAR_AHEAD),
            Span::styled(" The lyrics have swears. Press D again to download it anyway.", Style::new().fg(SWEAR_AHEAD).bold()),
        ]),
        Save::Checking => Line::from(Span::styled("Checking your library…", Style::new().fg(MUTED))),
        Save::Downloading { done, total } => Line::from(Span::styled(format!("Downloading {}", progress_text(*done, *total)), Style::new().fg(ACCENT))),
        Save::Converting => Line::from(Span::styled("Saving as MP3 and running Featfix…", Style::new().fg(ACCENT))),
        Save::Saved(path) => Line::from(vec![
            Span::styled("✓ Saved to ", Style::new().fg(CLEAN).bold()),
            Span::raw(path.display().to_string()),
            Span::styled(format!("  (O: show in {})", library::FILE_MANAGER), Style::new().fg(MUTED)),
        ]),
        Save::Exists(path) => Line::from(vec![
            Span::styled("Already in your library: ", Style::new().fg(OWNED).bold()),
            Span::raw(path.display().to_string()),
            Span::styled(format!("  (O: show in {})", library::FILE_MANAGER), Style::new().fg(MUTED)),
        ]),
        Save::Failed(e) => Line::from(Span::styled(format!("✗ Download failed: {e}"), Style::new().fg(DIRTY))),
    }
}

/// Cuts `text` to `width` columns, ending in an ellipsis when it was longer.
fn fit(text: &str, width: usize) -> String {
    if Span::raw(text).width() <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = Span::raw(c.to_string()).width();
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

fn draw_search(frame: &mut Frame, app: &App) {
    let [header, input, results, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(3),
        Constraint::Min(5),
        Constraint::Length(3),
    ])
    .areas(frame.area());

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("♫ Music Fetcher Upbeat", Style::new().fg(ACCENT).bold()),
            Span::styled(format!(" v{}", update::VERSION), Style::new().fg(FAINT)),
            Span::styled(format!("   saves to {}", app.config.downloads().display()), Style::new().fg(MUTED)),
        ])),
        header.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }),
    );

    let cursor = if app.searching { " searching…" } else { "▏" };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("› ", Style::new().fg(ACCENT).bold()),
            Span::raw(app.query.clone()),
            Span::styled(cursor, Style::new().fg(ACCENT)),
        ]))
        .block(panel("Search")),
        input,
    );

    // Inside the borders, minus the column List keeps for the highlight symbol.
    let row_width = results.width.saturating_sub(3) as usize;
    let items: Vec<ListItem> = app
        .results
        .iter()
        .enumerate()
        .map(|(i, song)| {
            let length = song.duration.map(|d| clock(d as f64)).unwrap_or_default();
            let mut first = vec![Span::styled(format!(" {} ", i + 1), Style::new().fg(MUTED)), rating_badge(song), Span::raw(" ")];
            let mut owned = Vec::new();
            if app.in_library(song).is_some() {
                owned.push(Span::raw("  "));
                owned.push(badge("IN LIBRARY", OWNED));
            }
            let fixed = Line::from(first.clone()).width() + Line::from(owned.clone()).width() + length.len() + 3;
            first.push(Span::styled(fit(&song.title, row_width.saturating_sub(fixed).max(8)), Style::new().bold()));
            first.extend(owned);
            if !length.is_empty() {
                let used = Line::from(first.clone()).width() + length.len() + 1;
                first.push(Span::raw(" ".repeat(row_width.saturating_sub(used).max(2))));
                first.push(Span::styled(length, Style::new().fg(MUTED)));
            }
            let second = vec![Span::raw("     "), Span::styled(song.artist_line(), Style::new().fg(MUTED))];
            let item = ListItem::new(vec![Line::from(first), Line::from(second), Line::raw("")]);
            // The row colour goes on the item, not the list highlight: a highlight
            // style is painted over every cell, badges included.
            if i == app.selected { item.style(Style::new().bg(SELECTED)) } else { item }
        })
        .collect();
    let title = if app.results.is_empty() { "Results".to_string() } else { format!("Top {} results", app.results.len().min(RESULT_COUNT)) };
    let list = List::new(items).block(panel(&title)).highlight_symbol("▌");
    let mut state = ListState::default().with_selected((!app.results.is_empty()).then_some(app.selected));
    frame.render_stateful_widget(list, results, &mut state);

    let mut lines = Vec::new();
    if app.pending_explicit.as_ref().is_some_and(|id| app.results.get(app.selected).is_some_and(|s| &s.id == id)) {
        lines.push(Line::from(vec![
            badge("EXPLICIT", DIRTY),
            Span::styled(" This is the dirty version. Press Enter again to download it anyway.", Style::new().fg(DIRTY).bold()),
        ]));
    } else if let Some(notice) = &app.notice {
        lines.push(Line::from(Span::styled(notice.clone(), Style::new().fg(DIRTY))));
    } else if let Some(info) = &app.info {
        lines.push(Line::from(Span::styled(info.clone(), Style::new().fg(CLEAN))));
    }
    let active: Vec<String> = app
        .saves
        .iter()
        .filter(|(id, _)| app.save_visible(id))
        .filter_map(|(_, (title, state))| match state {
            Save::Downloading { done, total } => Some(format!("{title}: {}", progress_text(*done, *total))),
            Save::Checking | Save::Converting => Some(format!("{title}: saving…")),
            Save::Saved(_) => Some(format!("{title}: saved ✓")),
            Save::Failed(_) => Some(format!("{title}: failed ✗")),
            _ => None,
        })
        .collect();
    if !active.is_empty() {
        lines.push(Line::from(Span::styled(active.join("   "), Style::new().fg(ACCENT))));
    }
    let play = if app.config.download_on_enter { "save & play" } else { "play" };
    lines.push(Line::from(Span::styled(
        format!("Enter search / {play}  ·  ↑↓ select  ·  1-5 {play}  ·  Esc clear  ·  F2 settings  ·  Ctrl+C quit"),
        Style::new().fg(MUTED),
    )));
    let start = lines.len().saturating_sub(3);
    frame.render_widget(Paragraph::new(lines.split_off(start)).alignment(Alignment::Center), footer);
}

/// Where the setup screen puts its clickable parts; drawing and mouse
/// handling both use it, so a click always lands on what is shown.
pub struct SetupLayout {
    pub panel: Rect,
    pub arl: Rect,
    pub reveal: Rect,
    pub arl_hint: Rect,
    pub library: Rect,
    pub library_hint: Rect,
    pub download_on_enter: Rect,
    pub output: Rect,
    pub ffmpeg: Rect,
    pub save: Rect,
    pub cancel: Rect,
    pub message: Rect,
    pub help: Rect,
}

pub fn setup_layout(area: Rect) -> SetupLayout {
    let width = area.width.saturating_sub(4).min(84);
    let [_, column, _] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(width), Constraint::Fill(1)]).areas(area);
    let [_, panel, help, _] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(20), Constraint::Length(1), Constraint::Fill(1)])
            .areas(column);
    let inner = panel.inner(ratatui::layout::Margin { horizontal: 2, vertical: 1 });
    let row = |offset: u16, height: u16| {
        let y = (inner.y + offset).min(inner.bottom());
        Rect::new(inner.x, y, inner.width, height.min(inner.bottom().saturating_sub(y)))
    };
    let arl = row(1, 3);
    let reveal_width = 10.min(arl.width);
    let reveal = Rect::new(arl.right().saturating_sub(reveal_width + 1), arl.y, reveal_width, arl.height.min(1));
    let buttons = row(15, 1);
    let [_, save, _, cancel, _] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(10),
        Constraint::Length(3),
        Constraint::Length(10),
        Constraint::Fill(1),
    ])
    .areas(buttons);
    SetupLayout {
        panel,
        arl,
        reveal,
        arl_hint: row(4, 1),
        library: row(6, 3),
        library_hint: row(9, 1),
        download_on_enter: row(11, 1),
        output: row(12, 1),
        ffmpeg: row(13, 1),
        save,
        cancel,
        message: row(17, 1),
        help,
    }
}

/// Where the output device list sits over the settings, shared by drawing and clicks.
pub struct DeviceMenuLayout {
    pub panel: Rect,
    /// The index of the entry on the first row, when the list is longer than the screen.
    pub first: usize,
    /// One row per visible entry, from `first` on.
    pub rows: Vec<Rect>,
}

pub fn device_menu_layout(area: Rect, count: usize, selected: usize) -> DeviceMenuLayout {
    let width = area.width.saturating_sub(8).min(72);
    let visible = (count as u16).min(area.height.saturating_sub(4)).max(1);
    let [_, column, _] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(width), Constraint::Fill(1)]).areas(area);
    let [_, panel, _] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(visible + 2), Constraint::Fill(1)]).areas(column);
    let inner = panel.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
    let first = selected.saturating_sub(visible as usize - 1).min(count.saturating_sub(visible as usize));
    let shown = count.saturating_sub(first).min(inner.height as usize);
    let rows = (0..shown as u16).map(|i| Rect::new(inner.x, inner.y + i, inner.width, 1)).collect();
    DeviceMenuLayout { panel, first, rows }
}

fn draw_device_menu(frame: &mut Frame, menu: &DeviceMenu) {
    let layout = device_menu_layout(frame.area(), menu.entries.len(), menu.selected);
    frame.render_widget(Clear, layout.panel);
    frame.render_widget(panel("Output device · Enter choose · Esc cancel"), layout.panel);
    for (offset, row) in layout.rows.iter().enumerate() {
        let index = layout.first + offset;
        let (name, connected) = &menu.entries[index];
        let focused = index == menu.selected;
        let marker = Span::styled(if focused { "› " } else { "  " }, Style::new().fg(ACCENT).bold());
        let label = if name.is_empty() { "System default".to_string() } else { name.clone() };
        let style = if focused { Style::new().fg(ACCENT).bold() } else { Style::new().fg(Color::White) };
        let mut spans = vec![marker, Span::styled(fit(&label, row.width.saturating_sub(18) as usize), style)];
        if !connected {
            spans.push(Span::styled("  not connected", Style::new().fg(MUTED)));
        }
        let line = Paragraph::new(Line::from(spans));
        frame.render_widget(if focused { line.style(Style::new().bg(SELECTED)) } else { line }, *row);
    }
}

fn input_box(title: &str, focused: bool) -> Block<'_> {
    let border = if focused { ACCENT } else { FAINT };
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border))
        .title(Span::styled(format!(" {title} "), Style::new().fg(if focused { ACCENT } else { MUTED }).bold()))
}

/// The end of the text that fits, so the cursor side stays visible.
fn tail(text: &str, width: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= width {
        return text.to_string();
    }
    let keep = width.saturating_sub(1);
    std::iter::once('…').chain(chars[chars.len() - keep..].iter().copied()).collect()
}

fn button(label: &str, focused: bool) -> Paragraph<'_> {
    let style = if focused { Style::new().fg(Color::Black).bg(ACCENT).bold() } else { Style::new().fg(Color::White).bg(TRACK) };
    Paragraph::new(Span::styled(label, style)).alignment(Alignment::Center).style(style)
}

fn draw_setup(frame: &mut Frame, app: &App) {
    let setup = &app.setup;
    let layout = setup_layout(frame.area());
    let focus = setup.focus();
    frame.render_widget(panel("Music Fetcher Upbeat · Settings"), layout.panel);

    let field_width = layout.arl.width.saturating_sub(3) as usize;
    let cursor = |focused: bool| Span::styled(if focused { "▏" } else { "" }, Style::new().fg(ACCENT));
    let arl_text = if setup.arl.is_empty() {
        Span::styled("paste your ARL here", Style::new().fg(FAINT))
    } else if setup.reveal {
        Span::raw(tail(&setup.arl, field_width))
    } else {
        Span::raw(tail(&"•".repeat(setup.arl.chars().count()), field_width))
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![arl_text, cursor(focus == Field::Arl)])).block(input_box("Deezer ARL", focus == Field::Arl)),
        layout.arl,
    );
    let toggle = if setup.reveal { " ◉ hide " } else { " ◎ show " };
    frame.render_widget(Paragraph::new(Span::styled(toggle, Style::new().fg(ACCENT))).alignment(Alignment::Right), layout.reveal);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "Signed in on deezer.com: F12 → Application → Cookies → copy the “arl” value",
            Style::new().fg(MUTED),
        )),
        layout.arl_hint,
    );

    let library_text = if setup.library.is_empty() {
        Span::styled("click to choose a folder", Style::new().fg(FAINT))
    } else {
        Span::raw(tail(&setup.library, field_width))
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![library_text, cursor(focus == Field::Library)]))
            .block(input_box("Library folder · click or Enter to browse", focus == Field::Library)),
        layout.library,
    );
    let downloads = if setup.library.trim().is_empty() {
        "the Download folder inside it".to_string()
    } else {
        std::path::Path::new(setup.library.trim()).join("Download").display().to_string()
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!("Songs in this folder are never downloaded twice. New ones go to {downloads}"),
            Style::new().fg(MUTED),
        )),
        layout.library_hint,
    );

    let marker = |field: Field| Span::styled(if focus == field { "› " } else { "  " }, Style::new().fg(ACCENT).bold());
    let label = |field: Field, text: &'static str| {
        Span::styled(text, if focus == field { Style::new().fg(ACCENT).bold() } else { Style::new().fg(Color::White) })
    };
    let switch = if setup.download_on_enter { badge("ON", CLEAN) } else { Span::styled(" OFF ", Style::new().fg(Color::White).bg(TRACK)) };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            marker(Field::DownloadOnEnter),
            label(Field::DownloadOnEnter, "Download on Enter  "),
            switch,
            Span::styled("  save the song first, then play it from the library", Style::new().fg(MUTED)),
        ])),
        layout.download_on_enter,
    );
    let device = if setup.output_device.is_empty() { "System default".to_string() } else { setup.output_device.clone() };
    let device_note = match app.player.device() {
        _ if setup.output_device != app.config.output_device => "  applies when you save".to_string(),
        None => format!("  ✗ {}", app.player.error().unwrap_or("no audio device")),
        Some(now) if setup.output_device.is_empty() => format!("  now {now}"),
        Some(now) if now != setup.output_device => format!("  not available, playing on {now}"),
        Some(_) => String::new(),
    };
    let note_color = if app.player.device().is_none() { DIRTY } else { MUTED };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            marker(Field::Output),
            label(Field::Output, "Output device      "),
            Span::styled(fit(&device, (layout.output.width as usize).saturating_sub(40).max(12)), Style::new().fg(Color::White)),
            Span::styled(device_note, Style::new().fg(note_color)),
        ])),
        layout.output,
    );
    let ffmpeg_status = match &app.ffmpeg {
        FfmpegState::Checking => Span::styled("checking…", Style::new().fg(MUTED)),
        FfmpegState::Found(Source::Private) => Span::styled("✓ installed by this app", Style::new().fg(CLEAN)),
        FfmpegState::Found(Source::System) => Span::styled("✓ found on this PC", Style::new().fg(CLEAN)),
        FfmpegState::Missing if !ffmpeg::CAN_INSTALL => Span::styled("✗ missing · install it with your package manager", Style::new().fg(DIRTY)),
        FfmpegState::Missing => Span::styled("✗ missing · Enter to download (about 120 MB)", Style::new().fg(DIRTY)),
        FfmpegState::Installing { done, total } => {
            Span::styled(format!("downloading {}", progress_text(*done, *total)), Style::new().fg(ACCENT))
        }
        FfmpegState::Failed(e) => Span::styled(format!("✗ {e} · Enter to retry"), Style::new().fg(DIRTY)),
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![marker(Field::Ffmpeg), label(Field::Ffmpeg, "ffmpeg             "), ffmpeg_status])),
        layout.ffmpeg,
    );

    frame.render_widget(button("Save", focus == Field::Save), layout.save);
    let cancel = if app.config.complete() { "Cancel" } else { "Quit" };
    frame.render_widget(button(cancel, focus == Field::Cancel), layout.cancel);

    let message = if setup.checking {
        Span::styled("Checking your ARL with Deezer…", Style::new().fg(ACCENT))
    } else if setup.picking {
        Span::styled("Choose a folder in the window that opened…", Style::new().fg(ACCENT))
    } else if let Some(message) = &setup.message {
        Span::styled(format!("✗ {message}"), Style::new().fg(DIRTY))
    } else {
        Span::raw("")
    };
    frame.render_widget(Paragraph::new(message).alignment(Alignment::Center), layout.message);

    let escape = if app.config.complete() { "Esc cancel" } else { "Esc quit" };
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!("Tab next  ·  Enter select  ·  Ctrl+R show ARL  ·  Ctrl+S save  ·  {escape}"),
            Style::new().fg(MUTED),
        ))
        .alignment(Alignment::Center),
        layout.help,
    );
    if let Some(menu) = &setup.device_menu {
        draw_device_menu(frame, menu);
    }
}

fn draw_player(frame: &mut Frame, app: &App) {
    let Some(now) = &app.now else { return };
    let [header, body, progress, status, help] = Layout::vertical([
        Constraint::Length(4),
        Constraint::Min(5),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    let (fixed_artist, fixed_title) = now.song.fixed();
    let mut badges = if now.unflagged_swears() {
        vec![badge("EXPLICIT LYRICS", SWEAR_AHEAD), Span::styled(" Deezer lists it as clean", Style::new().fg(MUTED))]
    } else {
        vec![rating_badge(&now.song)]
    };
    if app.in_library(&now.song).is_some() {
        badges.push(Span::raw(" "));
        badges.push(badge("IN LIBRARY", OWNED));
    }
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(fixed_title, Style::new().bold().fg(Color::White))),
            Line::from(Span::styled(fixed_artist, Style::new().fg(MUTED))),
            Line::from(badges),
        ])
        .alignment(Alignment::Center)
        .block(Block::default().borders(Borders::BOTTOM).border_style(Style::new().fg(FAINT))),
        header,
    );

    draw_lyrics(frame, app, now, body);

    let position = app.player.position();
    let (ratio, label) = match &now.load {
        Load::Saving => match app.save_state(&now.song.id) {
            Some(Save::Downloading { done, total }) => (
                total.filter(|t| *t > 0).map_or(0.0, |t| *done as f64 / t as f64).clamp(0.0, 1.0),
                format!("Saving to your library {}", progress_text(*done, *total)),
            ),
            Some(Save::Converting) => (1.0, "Saving as MP3…".into()),
            _ => (0.0, "Checking your library…".into()),
        },
        Load::Ready { duration } => ((position / duration).clamp(0.0, 1.0), format!("{} / {}", clock(position), clock(*duration))),
        Load::Downloading { done, total } => (
            total.filter(|t| *t > 0).map_or(0.0, |t| *done as f64 / t as f64).clamp(0.0, 1.0),
            format!("Loading {}", progress_text(*done, *total)),
        ),
        Load::Decoding if now.local.is_some() => (0.0, "Loading from library…".into()),
        Load::Decoding => (0.0, "Decoding…".into()),
        Load::Failed(_) => (0.0, "Unavailable".into()),
    };
    let bar = progress.inner(ratatui::layout::Margin { horizontal: 2, vertical: 0 });
    let marks: Vec<usize> = match (&now.load, &now.lyrics) {
        (Load::Ready { duration }, LyricsState::Found(lyrics)) if now.marks_swears() && *duration > 0.0 => lyrics
            .explicit_times
            .iter()
            .map(|t| ((t - lyrics.offset()).max(0.0) / duration * bar.width as f64) as usize)
            .filter(|&x| x < bar.width as usize)
            .collect(),
        _ => Vec::new(),
    };
    frame.render_widget(Paragraph::new(marked_progress_bar(bar.width, ratio, &label, &marks)), bar);

    let player = &app.player;
    let state = match &now.load {
        Load::Failed(e) => Span::styled(format!("✗ {e}"), Style::new().fg(DIRTY)),
        _ if player.device().is_none() => {
            Span::styled(format!("✗ {} · retrying", player.error().unwrap_or("no audio device")), Style::new().fg(DIRTY))
        }
        Load::Ready { .. } if player.finished() => Span::styled("■ Finished", Style::new().fg(MUTED)),
        Load::Ready { .. } if player.is_playing() => Span::styled("▶ Playing", Style::new().fg(ACCENT).bold()),
        Load::Ready { .. } => Span::styled("▌▌ Paused", Style::new().fg(Color::Yellow).bold()),
        _ => Span::styled("… Loading", Style::new().fg(MUTED)),
    };
    let volume = player.volume();
    let filled = (volume * 10.0).round() as usize;
    let mut first = vec![
        state,
        Span::raw("    "),
        Span::styled("Vol ", Style::new().fg(MUTED)),
        Span::styled("▮".repeat(filled), Style::new().fg(ACCENT)),
        Span::styled("▯".repeat(10 - filled.min(10)), Style::new().fg(FAINT)),
        Span::styled(format!(" {:.0}%", volume * 100.0), Style::new().fg(MUTED)),
    ];
    if now.local.is_some() {
        first.push(Span::styled("    from library", Style::new().fg(OWNED).bold()));
    }
    if let LyricsState::Found(lyrics) = &now.lyrics {
        let kind = if lyrics.word_synced { "word-synced" } else { "line-synced" };
        first.push(Span::styled(format!("    lyrics: {kind} · {}", lyrics.source), Style::new().fg(FAINT)));
    }
    let second = match (app.save_state(&now.song.id), &now.local) {
        (Some(save), _) => save_line(save, now.song.explicit),
        (None, _) if app.info.is_some() => Line::from(Span::styled(app.info.clone().unwrap_or_default(), Style::new().fg(CLEAN))),
        (None, Some(path)) => Line::from(vec![
            Span::styled("In your library: ", Style::new().fg(OWNED).bold()),
            Span::raw(path.display().to_string()),
            Span::styled(format!("  (O: show in {})", library::FILE_MANAGER), Style::new().fg(MUTED)),
        ]),
        (None, None) => Line::raw(""),
    };
    frame.render_widget(Paragraph::new(vec![Line::from(first), second]).alignment(Alignment::Center), status);

    let save_key = if app.song_path().is_some() { format!("O show in {}", library::FILE_MANAGER) } else { "D download".into() };
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!("Space play/pause  ·  {save_key}  ·  ↑↓ volume  ·  ←→ seek 5s  ·  Esc back to search"),
            Style::new().fg(MUTED),
        ))
        .alignment(Alignment::Center),
        help,
    );
}

fn draw_lyrics(frame: &mut Frame, app: &App, now: &NowPlaying, area: Rect) {
    let area = area.inner(ratatui::layout::Margin { horizontal: 2, vertical: 1 });
    let lyrics = match &now.lyrics {
        LyricsState::Found(lyrics) => lyrics,
        LyricsState::Loading => return centered_note(frame, area, "Looking for lyrics…"),
        LyricsState::Missing => return centered_note(frame, area, "No synced lyrics found for this song."),
    };
    let time = app.player.position() + lyrics.offset();
    let active = lyrics.active(time);
    let anchor = active.first().copied();
    let width = area.width.max(1) as usize;
    let half = (area.height / 2) as usize;

    let mut text: Vec<Line> = vec![Line::raw(""); half];
    let mut before = 0usize;
    for index in 0..lyrics.lines.len() {
        let rendered = render_line(lyrics, index, &active, time, now.marks_swears());
        let height = rendered.width().div_ceil(width).max(1) + 1;
        if anchor.is_some_and(|a| index < a) {
            before += height;
        }
        text.push(rendered);
        text.push(Line::raw(""));
    }
    let scroll = if anchor.is_some() { before } else { half.saturating_sub(1) };
    frame.render_widget(
        Paragraph::new(text).alignment(Alignment::Center).wrap(Wrap { trim: true }).scroll((scroll.min(u16::MAX as usize) as u16, 0)),
        area,
    );
}

fn centered_note(frame: &mut Frame, area: Rect, note: &str) {
    let [_, middle, _] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1), Constraint::Fill(1)]).areas(area);
    frame.render_widget(Paragraph::new(Span::styled(note.to_string(), Style::new().fg(MUTED))).alignment(Alignment::Center), middle);
}

/// Pushes `chars` as spans, using `marked` for the chars inside `ranges`;
/// `offset` is the index of the first char within the text the ranges refer to.
fn push_marked(spans: &mut Vec<Span<'static>>, chars: &[char], offset: usize, base: Style, marked: Style, ranges: &[(usize, usize)]) {
    let mut run = String::new();
    let mut run_marked = false;
    for (i, &c) in chars.iter().enumerate() {
        let at = offset + i;
        let is_marked = ranges.iter().any(|&(start, end)| (start..end).contains(&at));
        if is_marked != run_marked && !run.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut run), if run_marked { marked } else { base }));
        }
        run_marked = is_marked;
        run.push(c);
    }
    if !run.is_empty() {
        spans.push(Span::styled(run, if run_marked { marked } else { base }));
    }
}

fn render_line(lyrics: &Lyrics, index: usize, active: &[usize], time: f64, explicit: bool) -> Line<'static> {
    let line = &lyrics.lines[index];
    let no_ranges: &[(usize, usize)] = &[];
    let line_ranges = if explicit { line.explicit.as_slice() } else { no_ranges };
    let is_current = active.contains(&index);
    let past = !is_current && line.time <= time;
    let dim = Style::new().fg(if past { FAINT } else { MUTED });

    if line.instrumental {
        let notes = if is_current {
            let count = 1 + ((time * 1.5).max(0.0) as usize % 3);
            vec!["♪"; count].join("  ")
        } else {
            "♪".to_string()
        };
        return Line::from(Span::styled(notes, if is_current { Style::new().fg(ACCENT).bold() } else { dim }));
    }
    let chars: Vec<char> = line.text.chars().collect();
    let mut spans = Vec::new();
    if !is_current {
        let swear = Style::new().fg(if past { SWEAR_PAST } else { SWEAR_AHEAD });
        push_marked(&mut spans, &chars, 0, dim, swear, line_ranges);
        return Line::from(spans);
    }
    if !lyrics.word_synced || line.words.is_empty() {
        let lit = Style::new().fg(ACCENT).add_modifier(Modifier::BOLD);
        push_marked(&mut spans, &chars, 0, lit, lit.fg(SWEAR_SUNG), line_ranges);
        return Line::from(spans);
    }

    let sung = Style::new().fg(ACCENT).add_modifier(Modifier::BOLD);
    let unsung = Style::new().fg(Color::Rgb(200, 200, 210));
    for word in &line.words {
        let ranges = if explicit { word.explicit.as_slice() } else { no_ranges };
        let mut sung_style = sung;
        let mut unsung_style = unsung;
        if word.background {
            sung_style = sung_style.add_modifier(Modifier::ITALIC);
            unsung_style = unsung_style.add_modifier(Modifier::ITALIC).fg(MUTED);
        }
        let progress = if word.duration > 0.0 { ((time - word.time) / word.duration).clamp(0.0, 1.0) } else if time >= word.time { 1.0 } else { 0.0 };
        let trimmed = word.text.trim_end();
        let chars: Vec<char> = trimmed.chars().collect();
        let lit = (progress * chars.len() as f64).ceil() as usize;
        let lit = if time < word.time { 0 } else { lit.min(chars.len()) };
        push_marked(&mut spans, &chars[..lit], 0, sung_style, sung_style.fg(SWEAR_SUNG), ranges);
        push_marked(&mut spans, &chars[lit..], lit, unsung_style, unsung_style.fg(SWEAR_AHEAD).add_modifier(Modifier::BOLD), ranges);
        let trailing = &word.text[trimmed.len()..];
        if !trailing.is_empty() {
            spans.push(Span::raw(trailing.to_string()));
        }
    }
    Line::from(spans)
}
