use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Position, Rect};

use crate::api::{ARL_REJECTED, Account, Client, Song};
use crate::audio::{self, Pcm, Player};
use crate::config::{self, Config};
use crate::ffmpeg::{self, Source};
use crate::library::{self, Index};
use crate::lyrics::{self, Lyrics};
use crate::update::{self, Update};
use crate::{picker, ui};

pub const RESULT_COUNT: usize = 5;
/// How long a status message stays in the search footer.
const NOTICE_TIME: Duration = Duration::from_secs(8);

pub enum Screen {
    Setup,
    Search,
    Player,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Arl,
    Library,
    DownloadOnEnter,
    Output,
    Ffmpeg,
    Save,
    Cancel,
}

const FIELDS: [Field; 7] =
    [Field::Arl, Field::Library, Field::DownloadOnEnter, Field::Output, Field::Ffmpeg, Field::Save, Field::Cancel];

/// The list the output device is picked from: "System default" first (an empty
/// name), then the devices plugged in, then the saved one if it is not.
pub struct DeviceMenu {
    pub entries: Vec<(String, bool)>,
    pub selected: usize,
}

#[derive(Default)]
pub struct Setup {
    pub arl: String,
    pub library: String,
    pub download_on_enter: bool,
    /// The chosen sound device; empty follows the system default.
    pub output_device: String,
    pub device_menu: Option<DeviceMenu>,
    pub focus: Option<Field>,
    pub reveal: bool,
    pub checking: bool,
    pub picking: bool,
    pub message: Option<String>,
    serial: u64,
}

impl Setup {
    pub fn focus(&self) -> Field {
        self.focus.unwrap_or(Field::Arl)
    }

    fn text_field(&mut self) -> Option<&mut String> {
        match self.focus() {
            Field::Arl => Some(&mut self.arl),
            Field::Library => Some(&mut self.library),
            _ => None,
        }
    }

    fn step(&mut self, forward: bool) {
        let index = FIELDS.iter().position(|f| *f == self.focus()).unwrap_or(0);
        let next = if forward { (index + 1) % FIELDS.len() } else { (index + FIELDS.len() - 1) % FIELDS.len() };
        self.focus = Some(FIELDS[next]);
    }
}

pub enum Load {
    /// Saving to the library first; progress lives in the song's `Save` state.
    Saving,
    Downloading { done: u64, total: Option<u64> },
    Decoding,
    Ready { duration: f64 },
    Failed(String),
}

pub enum LyricsState {
    Loading,
    Missing,
    Found(Lyrics),
}

#[derive(Clone)]
pub enum Save {
    ConfirmExplicit,
    Checking,
    Downloading { done: u64, total: Option<u64> },
    Converting,
    Saved(PathBuf),
    Exists(PathBuf),
    Failed(String),
}

impl Save {
    pub fn busy(&self) -> bool {
        matches!(self, Save::Checking | Save::Downloading { .. } | Save::Converting)
    }
}

pub enum FfmpegState {
    Checking,
    Found(Source),
    Missing,
    Installing { done: u64, total: Option<u64> },
    Failed(String),
}

pub enum UpdateState {
    Prompt,
    Downloading { done: u64, total: u64 },
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UpdateChoice {
    Update,
    Later,
    Skip,
}

pub const UPDATE_CHOICES: [UpdateChoice; 3] = [UpdateChoice::Update, UpdateChoice::Later, UpdateChoice::Skip];

pub struct UpdatePrompt {
    pub update: Update,
    pub state: UpdateState,
    pub focus: UpdateChoice,
}

pub struct NowPlaying {
    pub song: Song,
    pub load: Load,
    pub lyrics: LyricsState,
    /// Set when the song plays from the library instead of Deezer.
    pub local: Option<PathBuf>,
}

impl NowPlaying {
    /// The lyrics have swears but Deezer does not flag the song. Its edited
    /// versions are left out, since their swears are muted.
    pub fn unflagged_swears(&self) -> bool {
        !self.song.explicit && !self.song.edited && matches!(&self.lyrics, LyricsState::Found(l) if !l.explicit_times.is_empty())
    }

    /// Whether swears are coloured in the lyrics and marked on the timeline.
    pub fn marks_swears(&self) -> bool {
        self.song.explicit || self.unflagged_swears()
    }
}

pub enum Event {
    Searched { serial: u64, result: Result<Vec<Song>, String> },
    Indexed(Index),
    LoadProgress { session: u64, done: u64, total: Option<u64> },
    Decoding { session: u64 },
    PlayingLocal { session: u64, path: PathBuf },
    Loaded { session: u64, result: Result<Pcm, String> },
    LyricsDone { session: u64, lyrics: Option<Lyrics> },
    SaveState { id: String, state: Save },
    /// A save started by Enter found the song already in the library.
    SaveDropped { id: String },
    Details { session: u64, song: Song },
    FfmpegFound(Option<Source>),
    FfmpegProgress { done: u64, total: Option<u64> },
    FfmpegInstalled(Result<PathBuf, String>),
    ArlChecked { serial: u64, result: Result<(Client, Account), String> },
    FolderPicked(Option<PathBuf>),
    UpdateFound(Update),
    UpdateProgress { done: u64, total: u64 },
    UpdateInstalled(Result<PathBuf, String>),
}

pub struct App {
    pub config: Config,
    client: Arc<Client>,
    pub player: Player,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    pub screen: Screen,
    pub query: String,
    pub searched_query: String,
    pub results: Vec<Song>,
    pub selected: usize,
    pub searching: bool,
    search_serial: u64,
    pub notice: Option<String>,
    pub info: Option<String>,
    info_since: Instant,
    /// When each save finished, so the search footer can drop it after a while.
    finished: HashMap<String, Instant>,
    pub setup: Setup,
    pub index: Option<Index>,
    pub now: Option<NowPlaying>,
    session: u64,
    /// The current session for worker threads, so a save started by Enter
    /// skips decoding once the player is gone.
    live_session: Arc<AtomicU64>,
    pub saves: HashMap<String, (String, Save)>,
    /// The explicit song whose save Enter is waiting to have confirmed.
    pub pending_explicit: Option<String>,
    pub ffmpeg: FfmpegState,
    pub ffmpeg_prompt: bool,
    pub update: Option<UpdatePrompt>,
    /// Set once an update is installed; `main` starts this exe after quitting.
    pub relaunch: Option<PathBuf>,
    /// Set when something may have written over the screen (Linux audio libraries
    /// print while devices are listed); `main` then repaints everything.
    pub repaint: bool,
    pub quit: bool,
}

impl App {
    pub fn new(config: Config) -> Self {
        let (tx, rx) = channel();
        let player = Player::new(crate::config::load_volume(), &config.output_device);
        let complete = config.complete();
        if complete {
            let _ = fs::remove_dir_all(config.library.join(library::STAGING_DIR));
        }
        let mut app = Self {
            client: Arc::new(Client::new(&config.arl)),
            config,
            player,
            tx,
            rx,
            screen: Screen::Search,
            query: String::new(),
            searched_query: String::new(),
            results: Vec::new(),
            selected: 0,
            searching: false,
            search_serial: 0,
            notice: None,
            info: None,
            info_since: Instant::now(),
            finished: HashMap::new(),
            setup: Setup::default(),
            index: None,
            now: None,
            session: 0,
            live_session: Arc::default(),
            saves: HashMap::new(),
            pending_explicit: None,
            ffmpeg: FfmpegState::Checking,
            ffmpeg_prompt: false,
            update: None,
            relaunch: None,
            repaint: !cfg!(windows),
            quit: false,
        };
        update::cleanup();
        let tx = app.tx.clone();
        thread::spawn(move || {
            if let Ok(Some(found)) = update::check() {
                let _ = tx.send(Event::UpdateFound(found));
            }
        });
        let tx = app.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::FfmpegFound(ffmpeg::find()));
        });
        if complete {
            app.rescan();
        } else {
            app.open_setup(None);
        }
        app
    }

    /// Mouse capture is only on in the setup screen, so text selection keeps
    /// working everywhere else.
    pub fn wants_mouse(&self) -> bool {
        matches!(self.screen, Screen::Setup)
    }

    pub fn open_setup(&mut self, message: Option<String>) {
        if matches!(self.screen, Screen::Player) {
            self.close_player();
        }
        let library = if self.config.library.as_os_str().is_empty() {
            config::suggested_library().unwrap_or_default()
        } else {
            self.config.library.clone()
        };
        self.setup = Setup {
            arl: self.config.arl.clone(),
            library: library.display().to_string(),
            download_on_enter: self.config.download_on_enter,
            output_device: self.config.output_device.clone(),
            message,
            serial: self.setup.serial + 1,
            ..Setup::default()
        };
        self.screen = Screen::Setup;
    }

    fn close_setup(&mut self) {
        self.setup.serial += 1;
        if self.config.complete() {
            self.screen = Screen::Search;
        } else {
            self.quit = true;
        }
    }

    fn save_setup(&mut self) {
        let setup = &mut self.setup;
        if setup.checking {
            return;
        }
        let arl: String = setup.arl.chars().filter(|c| !c.is_whitespace()).collect();
        let library = crate::config::expand_home(setup.library.trim());
        if arl.is_empty() {
            setup.message = Some("Paste your Deezer ARL first.".into());
            setup.focus = Some(Field::Arl);
            return;
        }
        if library.as_os_str().is_empty() || !library.is_dir() {
            setup.message = Some("Choose a library folder that exists.".into());
            setup.focus = Some(Field::Library);
            return;
        }
        setup.arl = arl.clone();
        setup.checking = true;
        setup.message = None;
        setup.serial += 1;
        let (serial, tx) = (setup.serial, self.tx.clone());
        thread::spawn(move || {
            let client = Client::new(&arl);
            let result = client.check().map(|account| (client, account));
            let _ = tx.send(Event::ArlChecked { serial, result });
        });
    }

    fn on_arl_checked(&mut self, client: Client, account: Account) {
        let config = Config {
            arl: self.setup.arl.clone(),
            library: crate::config::expand_home(self.setup.library.trim()),
            downloads_override: self.config.downloads_override.clone(),
            download_on_enter: self.setup.download_on_enter,
            output_device: self.setup.output_device.clone(),
        };
        if let Err(e) = crate::config::save(&config) {
            self.setup.message = Some(e);
            return;
        }
        let first = self.config.library.as_os_str().is_empty();
        let moved = config.library != self.config.library && !first;
        if moved && !self.saves.values().any(|(_, s)| s.busy()) {
            let _ = fs::remove_dir_all(self.staging());
        }
        let device_changed = config.output_device != self.config.output_device;
        self.client = Arc::new(client);
        self.config = config;
        if moved || first {
            let _ = fs::remove_dir_all(self.staging());
        }
        self.index = None;
        self.rescan();
        let quality = if account.high_quality { "Songs save at 320 kbps." } else { "Free account: songs save at 128 kbps." };
        let mut info = format!("Signed in to Deezer as {}. {quality}", account.name);
        if device_changed {
            info = format!("{info} {}", self.player.set_device(&self.config.output_device));
            self.repaint = !cfg!(windows);
        }
        self.show_info(info);
        self.notice = None;
        self.screen = Screen::Search;
    }

    fn pick_library(&mut self) {
        if self.setup.picking {
            return;
        }
        self.setup.focus = Some(Field::Library);
        self.setup.picking = true;
        let start = crate::config::expand_home(self.setup.library.trim());
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::FolderPicked(picker::pick_folder(Some(&start))));
        });
    }

    fn open_device_menu(&mut self) {
        let chosen = self.setup.output_device.clone();
        let mut entries: Vec<(String, bool)> =
            std::iter::once((String::new(), true)).chain(crate::output::devices().into_iter().map(|d| (d, true))).collect();
        if !chosen.is_empty() && !entries.iter().any(|(name, _)| *name == chosen) {
            entries.push((chosen.clone(), false));
        }
        let selected = entries.iter().position(|(name, _)| *name == chosen).unwrap_or(0);
        self.setup.focus = Some(Field::Output);
        self.setup.device_menu = Some(DeviceMenu { entries, selected });
        self.repaint = !cfg!(windows);
    }

    fn pick_device(&mut self, index: usize) {
        if let Some(menu) = self.setup.device_menu.take() {
            if let Some((name, _)) = menu.entries.into_iter().nth(index) {
                self.setup.output_device = name;
            }
        }
    }

    fn on_device_menu_key(&mut self, key: KeyEvent) {
        let Some(menu) = &mut self.setup.device_menu else { return };
        let last = menu.entries.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc => self.setup.device_menu = None,
            KeyCode::Up | KeyCode::BackTab => menu.selected = menu.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => menu.selected = (menu.selected + 1).min(last),
            KeyCode::Home => menu.selected = 0,
            KeyCode::End => menu.selected = last,
            KeyCode::Enter | KeyCode::Char(' ') => {
                let index = menu.selected;
                self.pick_device(index);
            }
            _ => {}
        }
    }

    fn on_setup_key(&mut self, key: KeyEvent) {
        if self.setup.device_menu.is_some() {
            return self.on_device_menu_key(key);
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.close_setup(),
            KeyCode::Tab | KeyCode::Down => self.setup.step(true),
            KeyCode::BackTab | KeyCode::Up => self.setup.step(false),
            KeyCode::Char('r' | 'R') if control => self.setup.reveal = !self.setup.reveal,
            KeyCode::Char('s' | 'S') if control => self.save_setup(),
            KeyCode::Char('u' | 'U') if control => {
                if let Some(text) = self.setup.text_field() {
                    text.clear();
                }
            }
            KeyCode::Enter => match self.setup.focus() {
                Field::Arl => self.setup.focus = Some(Field::Library),
                Field::Library => self.pick_library(),
                Field::DownloadOnEnter => self.setup.download_on_enter = !self.setup.download_on_enter,
                Field::Output => self.open_device_menu(),
                Field::Ffmpeg => self.install_ffmpeg(),
                Field::Save => self.save_setup(),
                Field::Cancel => self.close_setup(),
            },
            KeyCode::Char(' ') if self.setup.focus() == Field::DownloadOnEnter => {
                self.setup.download_on_enter = !self.setup.download_on_enter;
            }
            KeyCode::Backspace => {
                if let Some(text) = self.setup.text_field() {
                    text.pop();
                }
            }
            KeyCode::Char(c) if !control => {
                let arl = self.setup.focus() == Field::Arl;
                if let Some(text) = self.setup.text_field() {
                    if !(arl && c.is_whitespace()) {
                        text.push(c);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn on_paste(&mut self, pasted: &str) {
        if self.update.is_some() || self.ffmpeg_prompt {
            return;
        }
        match self.screen {
            Screen::Setup => {
                let arl = self.setup.focus() == Field::Arl;
                if let Some(text) = self.setup.text_field() {
                    text.extend(pasted.chars().filter(|c| if arl { !c.is_whitespace() } else { !c.is_control() }));
                }
            }
            Screen::Search => self.query.extend(pasted.chars().filter(|c| !c.is_control())),
            Screen::Player => {}
        }
    }

    pub fn on_click(&mut self, column: u16, row: u16, area: Rect) {
        if !matches!(self.screen, Screen::Setup) || self.update.is_some() || self.ffmpeg_prompt {
            return;
        }
        let layout = ui::setup_layout(area);
        let at = Position::new(column, row);
        if let Some(menu) = &self.setup.device_menu {
            let menu = ui::device_menu_layout(area, menu.entries.len(), menu.selected);
            match menu.rows.iter().position(|r| r.contains(at)) {
                Some(offset) => self.pick_device(menu.first + offset),
                None => self.setup.device_menu = None,
            }
            return;
        }
        if layout.reveal.contains(at) {
            self.setup.reveal = !self.setup.reveal;
            self.setup.focus = Some(Field::Arl);
        } else if layout.arl.contains(at) {
            self.setup.focus = Some(Field::Arl);
        } else if layout.library.contains(at) {
            self.pick_library();
        } else if layout.download_on_enter.contains(at) {
            self.setup.focus = Some(Field::DownloadOnEnter);
            self.setup.download_on_enter = !self.setup.download_on_enter;
        } else if layout.output.contains(at) {
            self.open_device_menu();
        } else if layout.ffmpeg.contains(at) {
            self.setup.focus = Some(Field::Ffmpeg);
            self.install_ffmpeg();
        } else if layout.save.contains(at) {
            self.setup.focus = Some(Field::Save);
            self.save_setup();
        } else if layout.cancel.contains(at) {
            self.close_setup();
        }
    }

    pub fn staging(&self) -> PathBuf {
        self.config.library.join(library::STAGING_DIR)
    }

    fn rescan(&self) {
        let tx = self.tx.clone();
        let root = self.config.library.clone();
        thread::spawn(move || {
            let _ = tx.send(Event::Indexed(Index::scan(&root)));
        });
    }

    pub fn shutdown(&mut self) {
        self.player.stop();
        if !self.saves.values().any(|(_, s)| s.busy()) {
            let _ = fs::remove_dir_all(self.staging());
        }
    }

    pub fn in_library(&self, song: &Song) -> Option<PathBuf> {
        self.index.as_ref()?.find(song).map(PathBuf::from)
    }

    fn show_info(&mut self, text: String) {
        self.info = Some(text);
        self.info_since = Instant::now();
    }

    /// Whether a finished save still shows in the search footer.
    pub fn save_visible(&self, id: &str) -> bool {
        self.finished.get(id).is_none_or(|at| at.elapsed() < NOTICE_TIME)
    }

    fn expire_notices(&mut self) {
        if self.info.is_some() && self.info_since.elapsed() >= NOTICE_TIME {
            self.info = None;
        }
    }

    /// Downloads a private ffmpeg unless one is found or already downloading.
    fn install_ffmpeg(&mut self) {
        if matches!(self.ffmpeg, FfmpegState::Checking | FfmpegState::Found(_) | FfmpegState::Installing { .. }) {
            return;
        }
        self.ffmpeg = FfmpegState::Installing { done: 0, total: None };
        let tx = self.tx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let result = ffmpeg::install(|done, total| {
                let _ = progress_tx.send(Event::FfmpegProgress { done, total });
            });
            let _ = tx.send(Event::FfmpegInstalled(result));
        });
    }

    fn on_ffmpeg_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('n' | 'N') => self.ffmpeg_prompt = false,
            KeyCode::Enter if !ffmpeg::CAN_INSTALL => self.ffmpeg_prompt = false,
            KeyCode::Enter | KeyCode::Char('i' | 'I') => self.install_ffmpeg(),
            _ => {}
        }
    }

    pub fn drain_events(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            self.on_event(event);
        }
        if let Some(message) = self.player.tick() {
            self.show_info(message);
            self.repaint = !cfg!(windows);
        }
        self.expire_notices();
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Searched { serial, result } if serial == self.search_serial => {
                self.searching = false;
                match result {
                    Ok(mut songs) => {
                        songs.truncate(RESULT_COUNT);
                        self.notice = songs.is_empty().then(|| "No songs found.".to_string());
                        self.results = songs;
                        self.selected = 0;
                    }
                    Err(e) => self.notice = Some(format!("Search failed: {e}")),
                }
            }
            Event::Searched { .. } => {}
            Event::Details { session, song } => {
                if let Some(now) = self.current(session) {
                    now.song = song;
                }
            }
            Event::ArlChecked { serial, result } if serial == self.setup.serial => {
                self.setup.checking = false;
                match result {
                    Ok((client, account)) => self.on_arl_checked(client, account),
                    Err(e) => self.setup.message = Some(e),
                }
            }
            Event::ArlChecked { .. } => {}
            Event::FolderPicked(path) => {
                self.setup.picking = false;
                if let Some(path) = path {
                    self.setup.library = path.display().to_string();
                    self.setup.message = None;
                    self.setup.focus = Some(Field::Save);
                }
            }
            Event::UpdateFound(found) if found.version_code != config::load_skipped_update() => {
                self.update = Some(UpdatePrompt { update: found, state: UpdateState::Prompt, focus: UpdateChoice::Update });
            }
            Event::UpdateFound(_) => {}
            Event::UpdateProgress { done, total } => {
                if let Some(prompt) = &mut self.update {
                    prompt.state = UpdateState::Downloading { done, total };
                }
            }
            Event::UpdateInstalled(Ok(exe)) => {
                self.relaunch = Some(exe);
                self.quit = true;
            }
            Event::UpdateInstalled(Err(e)) => {
                if let Some(prompt) = &mut self.update {
                    prompt.state = UpdateState::Failed(e);
                }
            }
            Event::FfmpegFound(found) => {
                if matches!(self.ffmpeg, FfmpegState::Checking) {
                    self.ffmpeg = match found {
                        Some(source) => FfmpegState::Found(source),
                        None => {
                            self.ffmpeg_prompt = true;
                            FfmpegState::Missing
                        }
                    };
                }
            }
            Event::FfmpegProgress { done, total } => {
                if let FfmpegState::Installing { .. } = self.ffmpeg {
                    self.ffmpeg = FfmpegState::Installing { done, total };
                }
            }
            Event::FfmpegInstalled(Ok(_)) => {
                self.ffmpeg = FfmpegState::Found(Source::Private);
                self.ffmpeg_prompt = false;
                self.show_info("ffmpeg is installed. Songs can play now.".into());
            }
            Event::FfmpegInstalled(Err(e)) => self.ffmpeg = FfmpegState::Failed(e),
            Event::SaveDropped { id } => {
                if self.saves.get(&id).is_some_and(|(_, s)| matches!(s, Save::Checking)) {
                    self.saves.remove(&id);
                }
            }
            Event::Indexed(index) => self.index = Some(index),
            Event::LoadProgress { session, done, total } => {
                if let Some(now) = self.current(session) {
                    now.local = None;
                    now.load = Load::Downloading { done, total };
                }
            }
            Event::Decoding { session } => {
                if let Some(now) = self.current(session) {
                    now.load = Load::Decoding;
                }
            }
            Event::PlayingLocal { session, path } => {
                if let Some(now) = self.current(session) {
                    now.load = Load::Decoding;
                    now.local = Some(path);
                }
            }
            Event::Loaded { session, result } => self.on_loaded(session, result),
            Event::LyricsDone { session, lyrics } => {
                if let Some(now) = self.current(session) {
                    now.lyrics = match lyrics {
                        Some(lyrics) => LyricsState::Found(lyrics),
                        None => LyricsState::Missing,
                    };
                }
            }
            Event::SaveState { id, state } => {
                if let Save::Exists(path) = &state {
                    library::reveal(path);
                }
                if matches!(state, Save::Saved(_)) {
                    self.rescan();
                }
                let rejected = matches!(&state, Save::Failed(e) if e.starts_with(ARL_REJECTED));
                if state.busy() {
                    self.finished.remove(&id);
                } else {
                    self.finished.insert(id.clone(), Instant::now());
                }
                if let Some(entry) = self.saves.get_mut(&id) {
                    entry.1 = state;
                }
                if rejected && !matches!(self.screen, Screen::Setup) {
                    self.open_setup(Some(format!("{ARL_REJECTED}. Paste a fresh one to keep saving songs.")));
                }
            }
        }
    }

    fn current(&mut self, session: u64) -> Option<&mut NowPlaying> {
        if session != self.session { None } else { self.now.as_mut() }
    }

    fn on_loaded(&mut self, session: u64, result: Result<Pcm, String>) {
        if session != self.session {
            return;
        }
        let Some(now) = self.now.as_mut() else { return };
        let pcm = match result {
            Ok(pcm) => pcm,
            Err(e) => {
                let rejected = e.starts_with(ARL_REJECTED);
                now.load = Load::Failed(e);
                now.lyrics = LyricsState::Missing;
                if rejected {
                    self.open_setup(Some(format!("{ARL_REJECTED}. Paste a fresh one to keep playing songs.")));
                }
                return;
            }
        };
        let duration = pcm.duration();
        now.load = Load::Ready { duration };
        if let Some(listed) = self.results.iter_mut().find(|s| s.id == now.song.id) {
            listed.duration = Some(duration.round() as u32);
        }
        self.player.load(&pcm);
        let song = now.song.clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let query = lyrics::Query {
                artist: song.main_artist(),
                title: &song.title,
                duration,
                isrc: song.isrc.as_deref(),
            };
            let lyrics = lyrics::fetch(&query);
            let _ = tx.send(Event::LyricsDone { session, lyrics });
        });
    }

    fn search(&mut self) {
        let query = self.query.trim().to_string();
        if query.is_empty() {
            return;
        }
        self.search_serial += 1;
        self.searching = true;
        self.notice = None;
        self.info = None;
        self.searched_query = self.query.clone();
        self.rescan();
        let (serial, client, tx) = (self.search_serial, self.client.clone(), self.tx.clone());
        thread::spawn(move || {
            let _ = tx.send(Event::Searched { serial, result: client.search(&query) });
        });
    }

    /// Opens a result in the player. With download-on-Enter on, the song is
    /// saved to the library first and played from there; an explicit song
    /// needs a second Enter before it is saved.
    fn open(&mut self, index: usize) {
        let Some(song) = self.results.get(index).cloned() else { return };
        let busy = self.save_state(&song.id).is_some_and(Save::busy);
        let save = self.config.download_on_enter && !busy;
        if save && song.explicit && self.in_library(&song).is_none() && self.pending_explicit.as_deref() != Some(song.id.as_str()) {
            self.pending_explicit = Some(song.id.clone());
            return;
        }
        self.pending_explicit = None;
        if save {
            self.saves.insert(song.id.clone(), (song.title.clone(), Save::Checking));
        }
        self.session += 1;
        let session = self.session;
        self.live_session.store(session, Ordering::Relaxed);
        self.now = Some(NowPlaying {
            song: song.clone(),
            load: if save { Load::Saving } else { Load::Downloading { done: 0, total: None } },
            lyrics: LyricsState::Loading,
            local: None,
        });
        self.screen = Screen::Player;
        let (client, tx, staging, root, downloads, live) = (
            self.client.clone(),
            self.tx.clone(),
            self.staging(),
            self.config.library.clone(),
            self.config.downloads(),
            self.live_session.clone(),
        );
        thread::spawn(move || {
            let mut song = song;
            if client.details(&mut song).is_ok() {
                let _ = tx.send(Event::Details { session, song: song.clone() });
            }
            // A fresh scan, so songs saved during this session count too. If the
            // local copy cannot be decoded, Deezer is still the fallback.
            if let Some(path) = Index::scan(&root).find(&song).map(PathBuf::from) {
                if save {
                    let _ = tx.send(Event::SaveDropped { id: song.id.clone() });
                }
                let _ = tx.send(Event::PlayingLocal { session, path: path.clone() });
                if let Ok(pcm) = audio::decode(&path) {
                    let _ = tx.send(Event::Loaded { session, result: Ok(pcm) });
                    return;
                }
            } else if save {
                let send = |state: Save| {
                    let _ = tx.send(Event::SaveState { id: song.id.clone(), state });
                };
                match save_song(&client, &song, &staging, &downloads, &send) {
                    Ok(path) => {
                        send(Save::Saved(path.clone()));
                        if live.load(Ordering::Relaxed) == session {
                            let _ = tx.send(Event::PlayingLocal { session, path: path.clone() });
                            let _ = tx.send(Event::Loaded { session, result: audio::decode(&path) });
                        }
                        return;
                    }
                    Err(e) => {
                        let rejected = e.starts_with(ARL_REJECTED);
                        send(Save::Failed(e));
                        if rejected || live.load(Ordering::Relaxed) != session {
                            return;
                        }
                    }
                }
            }
            let progress_tx = tx.clone();
            let result = client
                .audio(&song.id, true, |done, total| {
                    let _ = progress_tx.send(Event::LoadProgress { session, done, total });
                })
                .and_then(|audio| {
                    let _ = tx.send(Event::Decoding { session });
                    fs::create_dir_all(&staging).map_err(|e| format!("cannot create the temp folder ({e})"))?;
                    let file = staging.join(format!("play-{}-{session}.{}", song.id, library::extension_for(&audio.mime)));
                    fs::write(&file, &audio.bytes).map_err(|e| format!("cannot write the temp file ({e})"))?;
                    let decoded = audio::decode(&file);
                    let _ = fs::remove_file(&file);
                    decoded
                });
            let _ = tx.send(Event::Loaded { session, result });
        });
    }

    fn close_player(&mut self) {
        self.player.stop();
        self.session += 1;
        self.live_session.store(self.session, Ordering::Relaxed);
        self.now = None;
        self.screen = Screen::Search;
        self.rescan();
    }

    fn download(&mut self) {
        let Some(now) = &self.now else { return };
        let song = now.song.clone();
        let swears = song.explicit || now.unflagged_swears();
        if let Some(path) = self.in_library(&song) {
            library::reveal(&path);
            return;
        }
        let current = self.saves.get(&song.id).map(|(_, s)| s.clone());
        if current.as_ref().is_some_and(Save::busy) {
            return;
        }
        if swears && !matches!(current, Some(Save::ConfirmExplicit)) {
            self.saves.insert(song.id.clone(), (song.title.clone(), Save::ConfirmExplicit));
            return;
        }
        self.saves.insert(song.id.clone(), (song.title.clone(), Save::Checking));
        let (client, tx, root, staging, downloads) =
            (self.client.clone(), self.tx.clone(), self.config.library.clone(), self.staging(), self.config.downloads());
        thread::spawn(move || {
            let mut song = song;
            if song.isrc.is_none() {
                let _ = client.details(&mut song);
            }
            let id = song.id.clone();
            let send = |state: Save| {
                let _ = tx.send(Event::SaveState { id: id.clone(), state });
            };
            if let Some(existing) = Index::scan(&root).find(&song) {
                send(Save::Exists(existing.to_path_buf()));
                return;
            }
            match save_song(&client, &song, &staging, &downloads, &send) {
                Ok(path) => send(Save::Saved(path)),
                Err(e) => send(Save::Failed(e)),
            }
        });
    }

    /// Where the open song sits on disk: just saved, already owned, or played from the library.
    pub fn song_path(&self) -> Option<PathBuf> {
        let now = self.now.as_ref()?;
        match self.save_state(&now.song.id) {
            Some(Save::Saved(path) | Save::Exists(path)) => Some(path.clone()),
            _ => now.local.clone().or_else(|| self.in_library(&now.song)),
        }
    }

    pub fn save_state(&self, id: &str) -> Option<&Save> {
        self.saves.get(id).map(|(_, s)| s)
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.update.is_some() {
            return self.on_update_key(key);
        }
        if self.ffmpeg_prompt {
            return self.on_ffmpeg_key(key);
        }
        match self.screen {
            Screen::Setup => self.on_setup_key(key),
            Screen::Search => self.on_search_key(key),
            Screen::Player => self.on_player_key(key),
        }
    }

    fn on_update_key(&mut self, key: KeyEvent) {
        let Some(prompt) = &mut self.update else { return };
        if matches!(prompt.state, UpdateState::Downloading { .. }) {
            return;
        }
        let index = UPDATE_CHOICES.iter().position(|c| *c == prompt.focus).unwrap_or(0);
        let choice = match key.code {
            KeyCode::Left | KeyCode::BackTab => {
                prompt.focus = UPDATE_CHOICES[(index + UPDATE_CHOICES.len() - 1) % UPDATE_CHOICES.len()];
                return;
            }
            KeyCode::Right | KeyCode::Tab => {
                prompt.focus = UPDATE_CHOICES[(index + 1) % UPDATE_CHOICES.len()];
                return;
            }
            KeyCode::Enter => prompt.focus,
            KeyCode::Char('u' | 'U') => UpdateChoice::Update,
            KeyCode::Esc | KeyCode::Char('n' | 'N') => UpdateChoice::Later,
            KeyCode::Char('s' | 'S') => UpdateChoice::Skip,
            _ => return,
        };
        match choice {
            UpdateChoice::Update => self.install_update(),
            UpdateChoice::Later => self.update = None,
            UpdateChoice::Skip => {
                config::save_skipped_update(prompt.update.version_code);
                self.update = None;
            }
        }
    }

    fn install_update(&mut self) {
        let busy = self.saves.values().any(|(_, s)| s.busy());
        let Some(prompt) = &mut self.update else { return };
        if busy {
            prompt.state = UpdateState::Failed("Wait for the song being saved to finish, then update.".into());
            return;
        }
        prompt.state = UpdateState::Downloading { done: 0, total: 0 };
        let (found, tx) = (prompt.update.clone(), self.tx.clone());
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let result = update::install(&found, |done, total| {
                let _ = progress_tx.send(Event::UpdateProgress { done, total });
            });
            let _ = tx.send(Event::UpdateInstalled(result));
        });
    }

    fn on_search_key(&mut self, key: KeyEvent) {
        if !matches!(key.code, KeyCode::Enter | KeyCode::Char('1'..='9')) {
            self.pending_explicit = None;
        }
        match key.code {
            KeyCode::Esc => {
                self.search_serial += 1;
                self.searching = false;
                self.query.clear();
                self.searched_query.clear();
                self.results.clear();
                self.selected = 0;
                self.notice = None;
            }
            KeyCode::Enter => {
                let fresh = self.query.trim() != self.searched_query.trim() || self.results.is_empty();
                if fresh { self.search() } else { self.open(self.selected) }
            }
            KeyCode::F(2) => self.open_setup(None),
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(self.results.len().saturating_sub(1)),
            KeyCode::Backspace => {
                self.query.pop();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => self.query.clear(),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let (Some(digit), true) = (c.to_digit(10), self.query.trim() == self.searched_query.trim()) {
                    let index = digit as usize;
                    if (1..=self.results.len()).contains(&index) {
                        self.open(index - 1);
                        return;
                    }
                }
                self.query.push(c);
            }
            _ => {}
        }
    }

    fn on_player_key(&mut self, key: KeyEvent) {
        let confirming = self.now.as_ref().and_then(|n| self.save_state(&n.song.id)).is_some_and(|s| matches!(s, Save::ConfirmExplicit));
        if confirming && !matches!(key.code, KeyCode::Char('d' | 'D')) {
            if let Some(now) = &self.now {
                self.saves.remove(&now.song.id);
            }
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'Q') | KeyCode::Backspace => self.close_player(),
            KeyCode::Char(' ') | KeyCode::Char('p' | 'P') => self.player.toggle(),
            KeyCode::Char('d' | 'D') => self.download(),
            KeyCode::Char('o' | 'O') => {
                if let Some(path) = self.song_path() {
                    library::reveal(&path);
                }
            }
            KeyCode::Up | KeyCode::Char('+' | '=') => self.volume(0.05),
            KeyCode::Down | KeyCode::Char('-' | '_') => self.volume(-0.05),
            KeyCode::Left => self.seek(-5.0),
            KeyCode::Right => self.seek(5.0),
            _ => {}
        }
    }

    fn volume(&mut self, delta: f32) {
        self.player.change_volume(delta);
        config::save_volume(self.player.volume());
    }

    fn seek(&mut self, delta: f64) {
        self.player.seek_by(delta);
    }
}

/// The best format the account allows, saved as a Featfix-named MP3 with tags
/// and cover. Reports progress through `send` and returns the final path.
fn save_song(client: &Client, song: &Song, staging: &Path, downloads: &Path, send: &dyn Fn(Save)) -> Result<PathBuf, String> {
    let audio = client.audio(&song.id, false, |done, total| send(Save::Downloading { done, total }))?;
    send(Save::Converting);
    let cover = client.cover(song);
    library::save(audio, song, cover, staging, downloads)
}
