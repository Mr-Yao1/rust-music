use crate::auth::{self, QrStatus};
use crate::i18n::t;
use crate::lyrics_win::{LyricsEvent, LyricsState, NativeLyricsWindow};
use crate::model::{
    AccountState, Lang, LyricLine, Platform, PlayMode, Playlist, Quality, RemotePlaylistSummary,
    SavedData, SearchFilter, Song,
};
use crate::player::AudioEngine;
use crate::playlist;
use crate::resolver;
use crate::search;
use crate::smtc::{SmtcController, SmtcEvent};
use crate::storage;
use crate::tray_hotkey::{HotkeyController, SystemAction, TrayController};
use crate::win_platform;
use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, FontId, Layout, Margin, Rect, RichText,
    Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, UiBuilder, Vec2, ViewportCommand,
};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Search,
    Lyrics,
    Playlists,
    Queue,
    Favorites,
    History,
    Cache,
    Equalizer,
    Settings,
}

// Display order is independent of mobile search indices (Open remains index 4).
const SEARCH_CATALOGS: [(Platform, SearchFilter); 6] = [
    (Platform::Kuwo, SearchFilter::Kuwo),
    (Platform::QQ, SearchFilter::QQ),
    (Platform::Netease, SearchFilter::Netease),
    (Platform::Kugou, SearchFilter::Kugou),
    (Platform::Migu, SearchFilter::Migu),
    (Platform::Open, SearchFilter::Open),
];

#[path = "peer_ui.rs"]
mod peer_ui;
enum BgMsg {
    FileShare(Result<String, String>),
    SourceTest(usize, Result<(), String>),
    Library(usize, Result<(), String>),
    Local(u64, Vec<Song>),
    Folder(Result<Option<PathBuf>, ()>),
    DownloadProgress(String),
    DownloadDone(String, String, Result<PathBuf, String>),
    AutomaticCheck(crate::update::Status),
    UpdateChecked(crate::update::Status),
    UpdateReady(crate::installer::Download),
    SearchDone(u64, Vec<Song>),
    AudioReady {
        req_id: u64,
        song: Song,
        path: PathBuf,
        via: String,
    },
    AudioError {
        req_id: u64,
        error: String,
    },
    CoverReady {
        key: String,
        bytes: Vec<u8>,
        path: PathBuf,
    },
    LyricsReady {
        key: String,
        lines: Vec<LyricLine>,
    },
    PlaylistProgress(usize, usize),
    PlaylistImported(Result<Playlist, String>),
    QrKeyReady(Result<String, String>),
    QrCheckDone(String, QrStatus),
    AccountReady(Result<(AccountState, Vec<RemotePlaylistSummary>), String>),
    UserPlaylistsReady(Result<Vec<RemotePlaylistSummary>, String>),
}

#[derive(Clone, Copy)]
struct Pal {
    canvas: Color32,
    island: Color32,
    island_alt: Color32,
    input: Color32,
    line: Color32,
    text: Color32,
    dim: Color32,
    faint: Color32,
    accent: Color32,
    accent_soft: Color32,
    track: Color32,
    row_hover: Color32,
}

fn palette(dark: bool) -> Pal {
    if dark {
        Pal {
            canvas: Color32::from_rgb(33, 34, 42),
            island: Color32::from_rgb(76, 78, 89),
            island_alt: Color32::from_rgba_unmultiplied(55, 57, 68, 224),
            input: Color32::from_rgb(39, 41, 50),
            line: Color32::from_white_alpha(30),
            text: Color32::from_rgb(238, 241, 247),
            dim: Color32::from_rgb(142, 152, 170),
            faint: Color32::from_rgb(167, 171, 187),
            accent: Color32::from_rgb(118, 151, 255),
            accent_soft: Color32::from_rgb(41, 53, 83),
            track: Color32::from_rgba_unmultiplied(255, 255, 255, 26),
            row_hover: Color32::from_rgba_unmultiplied(255, 255, 255, 11),
        }
    } else {
        Pal {
            canvas: Color32::from_rgb(218, 218, 227),
            island: Color32::from_rgb(251, 251, 253),
            island_alt: Color32::from_rgb(237, 237, 242),
            input: Color32::from_rgb(222, 222, 227),
            line: Color32::from_black_alpha(22),
            text: Color32::from_rgb(23, 24, 29),
            dim: Color32::from_rgb(75, 76, 83),
            faint: Color32::from_rgb(105, 106, 115),
            accent: Color32::from_rgb(90, 116, 191),
            accent_soft: Color32::from_rgb(191, 196, 212),
            track: Color32::from_rgb(188, 189, 198),
            row_hover: Color32::from_white_alpha(44),
        }
    }
}

pub struct MusicApp {
    saved: SavedData,
    audio: AudioEngine,
    smtc: Option<SmtcController>,
    smtc_tx: Sender<SmtcEvent>,
    smtc_rx: Receiver<SmtcEvent>,
    tray: Option<TrayController>,
    hotkeys: HotkeyController,
    bg_tx: Sender<BgMsg>,
    bg_rx: Receiver<BgMsg>,

    nav: NavTab,
    search_input: String,
    search_filter: SearchFilter,
    search_results: Vec<Song>,
    searching: bool,
    search_seq: u64,
    last_query: String,

    playlist_input: String,
    importing_playlist: bool,
    import_progress: Option<(usize, usize)>,
    selected_playlist: Option<String>,
    favorite_tab: usize,
    favorite_selection: Option<String>,
    confirm_uncollect: bool,

    // QR login & account playlists
    qr_open: bool,
    qr_unikey: Option<String>,
    qr_tex: Option<TextureHandle>,
    qr_status_text: String,
    qr_polling: bool,
    qr_last_poll: Instant,
    cookie_input: String,
    logging_in_cookie: bool,
    remote_playlists: Vec<RemotePlaylistSummary>,
    loading_remote_playlists: bool,

    queue: Vec<Song>,
    current_index: Option<usize>,
    current_song: Option<Song>,
    current_via: String,
    loading_audio: bool,
    pending_stream: Option<(u64, u64)>,
    upcoming: resolver::prewarm::Next,
    play_seq: u64,

    cover_tex: Option<TextureHandle>,
    cover_key: Option<String>,
    cover_path: Option<PathBuf>,

    lyrics: Vec<LyricLine>,
    lyrics_key: Option<String>,

    status_msg: String,
    downloads: std::collections::HashSet<String>,
    download_tx: Sender<(Song, Quality, PathBuf, Lang)>,
    download_notice: Option<(String, Option<PathBuf>)>,
    picking: bool,
    source_testing: [bool; resolver::sources::COUNT],
    library_url: [String; 3],
    library_key: [String; 3],
    library_busy: [bool; 3],
    library_result: [String; 3],
    open_seq: u64,
    inbox_check: Instant,
    error_msg: Option<String>,

    seeking_pos: Option<f64>,
    last_smtc_state: (bool, bool, String),
    last_smtc_sync: Instant,
    cache_bytes: u64,
    cache_input: u32,
    last_cache_check: Instant,

    hidden_to_tray: bool,
    force_quit: bool,
    last_lang: Lang,
    start_instant: Instant,
    lyrics_win: NativeLyricsWindow,
    chrome_dark_synced: Option<bool>,
    lazy_fonts: LazyFonts,
    settings_page: usize,
    devices: peer_ui::Panel,
    brand_logo: TextureHandle,
    surface: crate::appearance::Surface,
    font_input: String,
    font_error: bool,
    startup: bool,
    startup_error: bool,
    next_update_check: Instant,
    update_notice: bool,
    update_status: crate::update::Status,
}

impl MusicApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let saved = storage::load_state();
        let cache_input = saved.settings.cache_gb.max(1);
        let initial_bytes = storage::maintain_cache(saved.settings.cache_gb, None);
        let lang = saved.settings.language;
        let audio = AudioEngine::new(saved.settings.volume);
        *audio.eq.lock().unwrap() = saved.settings.eq;
        let (smtc_tx, smtc_rx) = channel();
        let (bg_tx, bg_rx) = channel();
        let (download_tx, rx) = channel::<(Song, Quality, PathBuf, Lang)>();
        let tx = bg_tx.clone();
        let repaint = cc.egui_ctx.clone();
        thread::spawn(move || {
            for (song, q, dir, lang) in rx {
                let report = |n| {
                    let msg = format!(
                        "{} · {} · {}",
                        t(lang, "正在下载", "Downloading"),
                        song.title,
                        storage::format_bytes(n)
                    );
                    let _ = tx.send(BgMsg::DownloadProgress(msg));
                    repaint.request_repaint();
                };
                report(0);
                let result = crate::downloads::download(&song, q, &dir, lang, report);
                if tx
                    .send(BgMsg::DownloadDone(song.unique_key(), song.title, result))
                    .is_err()
                {
                    break;
                }
                repaint.request_repaint();
            }
        });
        let tray = TrayController::new(lang, cc);
        let hotkeys = HotkeyController::new(saved.settings.global_hotkeys);
        let mut lazy_fonts = LazyFonts::new();
        lazy_fonts.init_base(&cc.egui_ctx);
        let font_input = saved.settings.appearance.font.clone();
        let font_error = !font_input.is_empty() && !lazy_fonts.custom(&cc.egui_ctx, &font_input);
        // If user already has saved JP/KR songs in favorites/history/playlists, pre-warm only what's needed
        for s in saved.favorites.iter().chain(saved.history.iter()).take(200) {
            lazy_fonts.ensure_for_text(&cc.egui_ctx, &s.title);
            lazy_fonts.ensure_for_text(&cc.egui_ctx, &s.artist);
        }

        let selected_playlist = saved.playlists.first().map(|p| p.id.clone());
        let status_msg = t(
            lang,
            "可搜索 5 个音乐目录和开放曲库",
            "Search 5 music catalogs or browse open catalogs",
        )
        .to_string();

        let mut app = Self {
            saved,
            audio,
            smtc: None,
            smtc_tx,
            smtc_rx,
            tray,
            hotkeys,
            bg_tx,
            bg_rx,
            nav: if matches!(
                std::env::args().nth(1).as_deref(),
                Some("--updated" | "--update-failed")
            ) {
                NavTab::Settings
            } else {
                NavTab::Search
            },
            search_input: String::new(),
            search_filter: SearchFilter::All,
            search_results: Vec::new(),
            searching: false,
            search_seq: 0,
            last_query: String::new(),
            playlist_input: String::new(),
            importing_playlist: false,
            import_progress: None,
            selected_playlist,
            favorite_tab: 0,
            favorite_selection: None,
            confirm_uncollect: false,
            qr_open: false,
            qr_unikey: None,
            qr_tex: None,
            qr_status_text: String::new(),
            qr_polling: false,
            qr_last_poll: Instant::now(),
            cookie_input: String::new(),
            logging_in_cookie: false,
            remote_playlists: Vec::new(),
            loading_remote_playlists: false,
            queue: Vec::new(),
            current_index: None,
            current_song: None,
            current_via: String::new(),
            loading_audio: false,
            pending_stream: None,
            upcoming: Default::default(),
            play_seq: 0,
            cover_tex: None,
            cover_key: None,
            cover_path: None,
            lyrics: Vec::new(),
            lyrics_key: None,
            status_msg,
            downloads: Default::default(),
            download_tx,
            download_notice: None,
            picking: false,
            source_testing: [false; resolver::sources::COUNT],
            library_url: std::array::from_fn(crate::vault::restore),
            library_key: Default::default(),
            library_busy: [false; 3],
            library_result: Default::default(),
            open_seq: 0,
            inbox_check: Instant::now(),
            error_msg: None,
            seeking_pos: None,
            last_smtc_state: (false, false, String::new()),
            last_smtc_sync: Instant::now(),
            cache_bytes: initial_bytes,
            cache_input,
            last_cache_check: Instant::now(),
            hidden_to_tray: false,
            force_quit: false,
            last_lang: lang,
            start_instant: Instant::now(),
            lyrics_win: NativeLyricsWindow::new(),
            chrome_dark_synced: None,
            lazy_fonts,
            settings_page: 0,
            devices: peer_ui::Panel::new(),
            brand_logo: {
                let (_, pixels) = crate::tray_hotkey::build_r_icon_rgba(64);
                cc.egui_ctx.load_texture(
                    "Rust Music R",
                    ColorImage::from_rgba_unmultiplied([64, 64], &pixels),
                    TextureOptions::LINEAR,
                )
            },
            surface: crate::appearance::Surface::new(cc.egui_ctx.clone()),
            font_input,
            font_error,
            startup: crate::appearance::startup_enabled(),
            startup_error: false,
            next_update_check: Instant::now() + Duration::from_secs(6),
            update_notice: false,
            update_status: match std::env::args().nth(1).as_deref() {
                Some("--updated") => crate::update::Status::Updated,
                Some("--update-failed") => {
                    crate::update::Status::InstallError(crate::installer::Failure::Restart)
                }
                _ => crate::update::Status::Idle,
            },
        };
        apply_theme(&cc.egui_ctx, app.saved.settings.dark_mode);
        if !app.saved.history.is_empty() {
            app.queue = app.saved.history.clone();
        }
        // Automatically refresh remote playlists if user already logged in before
        if app.saved.account.is_some() {
            app.refresh_remote_playlists(&cc.egui_ctx);
        }
        app
    }

    fn lang(&self) -> Lang {
        self.saved.settings.language
    }

    fn persist(&self) {
        storage::save_state(&self.saved);
    }

    fn set_language(&mut self, lang: Lang) {
        self.saved.settings.language = lang;
        if lang != self.last_lang {
            self.last_lang = lang;
            if let Some(tray) = &self.tray {
                tray.update_language(lang);
            }
            self.status_msg = t(
                lang,
                "界面语言已切换为简体中文",
                "Interface language switched to English",
            )
            .to_string();
        }
        self.persist();
    }

    fn start_qr_login(&mut self, ctx: &egui::Context) {
        let lang = self.lang();
        self.qr_open = true;
        self.qr_unikey = None;
        self.qr_tex = None;
        self.qr_polling = false;
        self.qr_status_text = t(lang, "正在生成二维码…", "Generating QR code…").to_string();

        let tx = self.bg_tx.clone();
        let ctx_c = ctx.clone();
        thread::spawn(move || {
            let res = auth::create_qr_unikey();
            let _ = tx.send(BgMsg::QrKeyReady(res));
            ctx_c.request_repaint();
        });
    }

    fn start_cookie_login(&mut self, ctx: &egui::Context) {
        let lang = self.lang();
        let Some(cookie) = auth::normalize_cookie(&self.cookie_input) else {
            self.qr_status_text = t(
                lang,
                "请输入有效的 MUSIC_U 值或完整 Cookie 字符串",
                "Enter a valid MUSIC_U token or full Cookie string",
            )
            .to_string();
            return;
        };
        self.logging_in_cookie = true;
        self.qr_polling = false;
        self.qr_status_text = t(
            lang,
            "正在验证 Cookie 并拉取歌单…",
            "Verifying Cookie & loading playlists…",
        )
        .to_string();
        let tx = self.bg_tx.clone();
        let ctx_c = ctx.clone();
        thread::spawn(move || {
            let res = auth::fetch_account(&cookie).and_then(|acc| {
                let lists = auth::fetch_user_playlists(acc.uid, &acc.cookie)?;
                Ok((acc, lists))
            });
            let _ = tx.send(BgMsg::AccountReady(res));
            ctx_c.request_repaint();
        });
    }

    fn refresh_remote_playlists(&mut self, ctx: &egui::Context) {
        let Some(acc) = self.saved.account.clone() else {
            return;
        };
        self.loading_remote_playlists = true;
        let tx = self.bg_tx.clone();
        let ctx_c = ctx.clone();
        thread::spawn(move || {
            let res = auth::fetch_user_playlists(acc.uid, &acc.cookie);
            let _ = tx.send(BgMsg::UserPlaylistsReady(res));
            ctx_c.request_repaint();
        });
    }

    fn import_playlist_id(&mut self, raw: String, ctx: &egui::Context) {
        if raw.trim().is_empty() || self.importing_playlist {
            return;
        }
        let lang = self.lang();
        self.importing_playlist = true;
        self.import_progress = None;
        self.error_msg = None;
        self.status_msg = t(lang, "正在导入歌单…", "Importing playlist…").to_string();
        let cookie = self.saved.account.as_ref().map(|a| a.cookie.clone());
        let tx = self.bg_tx.clone();
        let ctx_c = ctx.clone();
        thread::spawn(move || {
            let tx_p = tx.clone();
            let ctx_p = ctx_c.clone();
            let res = playlist::import_playlist(&raw, cookie.as_deref(), move |done, total| {
                let _ = tx_p.send(BgMsg::PlaylistProgress(done, total));
                ctx_p.request_repaint();
            });
            let _ = tx.send(BgMsg::PlaylistImported(res));
            ctx_c.request_repaint();
        });
    }

    fn start_search(&mut self, ctx: &egui::Context) {
        let q = self.search_input.trim().to_string();
        if q.is_empty() {
            return;
        }
        let lang = self.lang();
        self.search_seq += 1;
        let seq = self.search_seq;
        let filter = self.search_filter;
        self.searching = true;
        self.search_results.clear();
        self.last_query = q.clone();
        self.error_msg = None;
        self.status_msg = match lang {
            Lang::Zh => format!("正在聚合搜索「{q}」…"),
            Lang::En => format!("Searching \"{q}\"…"),
        };
        self.nav = NavTab::Search;

        let tx = self.bg_tx.clone();
        let ctx_c = ctx.clone();
        thread::spawn(move || {
            let results = search::search_all(&q, filter, 15);
            let _ = tx.send(BgMsg::SearchDone(seq, results));
            ctx_c.request_repaint();
        });
    }

    pub fn open_files(&mut self, paths: Option<Vec<PathBuf>>, ctx: &egui::Context) {
        self.open_seq += 1;
        let seq = self.open_seq;
        let tx = self.bg_tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let paths = match paths {
                Some(p) => p,
                None => match crate::local::pick() {
                    Ok(p) if p.is_empty() => return,
                    other => other.unwrap_or_default(),
                },
            };
            let _ = tx.send(BgMsg::Local(seq, crate::local::tracks(paths)));
            ctx.request_repaint();
        });
    }

    fn play_from_list(&mut self, list: &[Song], index: usize, ctx: &egui::Context) {
        if list.is_empty() || index >= list.len() {
            return;
        }
        self.queue = list.to_vec();
        self.play_index(index, ctx);
    }

    fn play_index(&mut self, index: usize, ctx: &egui::Context) {
        let Some(song) = self.queue.get(index).cloned() else {
            return;
        };
        let lang = self.lang();
        self.upcoming = Default::default();
        self.current_index = Some(index);
        self.current_song = Some(song.clone());
        self.current_via = t(lang, "解析中…", "Resolving…").to_string();
        self.loading_audio = true;
        self.error_msg = None;
        self.status_msg = match lang {
            Lang::Zh => format!("正在解析：{} - {}", song.title, song.artist),
            Lang::En => format!("Resolving: {} - {}", song.title, song.artist),
        };
        self.seeking_pos = None;

        let key = song.unique_key();
        self.saved.history.retain(|s| s.unique_key() != key);
        self.saved.history.insert(0, song.clone());
        self.saved.history.truncate(80);
        self.persist();

        if let Some(smtc) = &mut self.smtc {
            smtc.set_metadata(&song, None, song.duration_secs as f64);
        }

        self.play_seq += 1;
        let req_id = self.play_seq;
        let quality = self.saved.settings.quality;
        let tx = self.bg_tx.clone();
        let ctx_a = ctx.clone();
        let locals: Vec<_> = self
            .queue
            .iter()
            .chain(&self.saved.favorites)
            .chain(&self.saved.history)
            .filter(|s| s.platform == Platform::Local)
            .cloned()
            .collect();
        let song_a = song.clone();
        let generation = resolver::sources::begin();
        self.audio.stop();
        self.pending_stream = Some((generation, 0));
        thread::spawn(move || {
            match resolver::fetch_with_library(&song_a, quality, &locals, generation) {
                Ok((path, via)) => {
                    let _ = tx.send(BgMsg::AudioReady {
                        req_id,
                        song: song_a,
                        path,
                        via,
                    });
                }
                Err(error) => {
                    let _ = tx.send(BgMsg::AudioError { req_id, error });
                }
            }
            ctx_a.request_repaint();
        });

        if self.cover_key.as_deref() != Some(&key) {
            self.cover_tex = None;
            self.cover_path = None;
            self.cover_key = Some(key.clone());
            let tx_c = self.bg_tx.clone();
            let ctx_c = ctx.clone();
            let song_c = song.clone();
            let key_c = key.clone();
            thread::spawn(move || {
                if let Some((bytes, path)) = resolver::fetch_cover_bytes(&song_c) {
                    let _ = tx_c.send(BgMsg::CoverReady {
                        key: key_c,
                        bytes,
                        path,
                    });
                    ctx_c.request_repaint();
                }
            });
        }

        if self.lyrics_key.as_deref() != Some(&key) {
            self.lyrics.clear();
            self.lyrics_key = Some(key.clone());
            let tx_l = self.bg_tx.clone();
            let ctx_l = ctx.clone();
            let song_l = song;
            let key_l = key;
            thread::spawn(move || {
                let lines = resolver::fetch_lyrics(&song_l);
                let _ = tx_l.send(BgMsg::LyricsReady { key: key_l, lines });
                ctx_l.request_repaint();
            });
        }
    }

    fn play_next(&mut self, manual: bool, ctx: &egui::Context) {
        if self.queue.is_empty() {
            return;
        }
        let len = self.queue.len();
        let next = match (self.saved.settings.play_mode, self.current_index) {
            (PlayMode::SingleLoop, Some(i)) if !manual => i,
            (PlayMode::Shuffle, Some(i)) if len > 1 => self.upcoming.shuffled(i, len),
            (_, Some(i)) => (i + 1) % len,
            (_, None) => 0,
        };
        self.play_index(next, ctx);
    }

    fn play_prev(&mut self, ctx: &egui::Context) {
        if self.queue.is_empty() {
            return;
        }
        let len = self.queue.len();
        let prev = match self.current_index {
            Some(0) | None => len - 1,
            Some(i) => i - 1,
        };
        self.play_index(prev, ctx);
    }

    fn stop_playback(&mut self) {
        self.play_seq += 1;
        self.pending_stream = None;
        self.loading_audio = false;
        resolver::sources::begin();
        resolver::prewarm::cancel();
        self.audio.stop();
    }
    fn toggle_play_pause(&mut self, ctx: &egui::Context) {
        let snap = self.audio.snapshot();
        if snap.is_playing {
            self.audio.pause();
        } else if snap.is_paused {
            self.audio.resume();
        } else if let Some(idx) = self.current_index {
            self.play_index(idx, ctx);
        } else if !self.queue.is_empty() {
            self.play_index(0, ctx);
        }
    }

    fn adjust_volume(&mut self, delta: f32) {
        let v = (self.saved.settings.volume + delta).clamp(0.0, 1.0);
        self.saved.settings.volume = v;
        self.audio.set_volume(v);
        self.persist();
    }

    fn show_main_window(&mut self, ctx: &egui::Context) {
        self.hidden_to_tray = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.hidden_to_tray = true;
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn handle_system_action(&mut self, act: SystemAction, ctx: &egui::Context) {
        match act {
            SystemAction::ShowWindow => self.show_main_window(ctx),
            SystemAction::TogglePlay => self.toggle_play_pause(ctx),
            SystemAction::Prev => self.play_prev(ctx),
            SystemAction::Next => self.play_next(true, ctx),
            SystemAction::ToggleLyrics => {
                self.saved.settings.show_floating_lyrics =
                    !self.saved.settings.show_floating_lyrics;
                self.persist();
            }
            SystemAction::VolUp => self.adjust_volume(0.05),
            SystemAction::VolDown => self.adjust_volume(-0.05),
            SystemAction::Quit => {
                self.force_quit = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn is_favorite(&self, song: &Song) -> bool {
        let key = song.unique_key();
        self.saved.favorites.iter().any(|s| s.unique_key() == key)
    }

    fn toggle_favorite(&mut self, song: &Song) {
        let key = song.unique_key();
        if let Some(pos) = self
            .saved
            .favorites
            .iter()
            .position(|s| s.unique_key() == key)
        {
            self.saved.favorites.remove(pos);
        } else {
            self.saved.favorites.insert(0, song.clone());
        }
        self.persist();
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        let lang = self.lang();
        while let Ok(msg) = self.bg_rx.try_recv() {
            match msg {
                BgMsg::FileShare(result) => self.devices.finish(result),
                BgMsg::SourceTest(i, result) => {
                    self.source_testing[i] = false;
                    if let Err(e) = result {
                        self.error_msg = Some(e)
                    }
                }
                BgMsg::Library(i, result) => {
                    self.library_busy[i] = false;
                    if result.is_ok() {
                        self.library_url[i] = resolver::libraries::address(i)
                    }
                    self.library_result[i] = result.err().unwrap_or_default();
                }
                BgMsg::Local(seq, list) => {
                    if seq != self.open_seq {
                        continue;
                    }
                    self.show_main_window(ctx);
                    if list.is_empty() {
                        self.error_msg = Some(
                            t(
                                lang,
                                "文件无法读取或音频格式不支持",
                                "Cannot read this audio file",
                            )
                            .into(),
                        );
                    } else {
                        self.nav = NavTab::Queue;
                        self.play_from_list(&list, 0, ctx);
                    }
                }
                BgMsg::Folder(folder) => {
                    self.picking = false;
                    match folder {
                        Ok(Some(p)) if crate::downloads::prepare(&p).is_ok() => {
                            self.saved.settings.download_dir = Some(p);
                            self.persist();
                        }
                        Ok(None) => {}
                        _ => {
                            self.download_notice = Some((
                                t(
                                    lang,
                                    "请选择缓存目录以外的可用文件夹",
                                    "Choose a valid folder outside the cache",
                                )
                                .into(),
                                None,
                            ))
                        }
                    }
                }
                BgMsg::DownloadProgress(msg) => self.download_notice = Some((msg, None)),
                BgMsg::DownloadDone(key, title, result) => {
                    self.downloads.remove(&key);
                    self.download_notice = Some(match result {
                        Ok(file) => (
                            format!(
                                "{} · {}",
                                t(lang, "下载完成", "Saved"),
                                file.file_name().unwrap_or_default().to_string_lossy()
                            ),
                            file.parent().map(PathBuf::from),
                        ),
                        Err(err) => (
                            format!(
                                "{} · {title} · {err}",
                                t(lang, "下载失败", "Download failed")
                            ),
                            None,
                        ),
                    });
                }
                BgMsg::AutomaticCheck(status) => self.finish_auto_check(status),
                BgMsg::UpdateChecked(status) => self.update_status = status,
                BgMsg::UpdateReady(file) => {
                    let installed = storage::save_for_update(&self.saved)
                        .map_err(|_| crate::installer::Failure::State)
                        .and_then(|_| crate::installer::install(file));
                    match installed {
                        Ok(()) => {
                            self.audio.stop();
                            self.force_quit = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                            return;
                        }
                        Err(err) => self.update_status = crate::update::Status::InstallError(err),
                    }
                }
                BgMsg::SearchDone(seq, results) => {
                    if seq == self.search_seq {
                        self.searching = false;
                        for s in &results {
                            self.lazy_fonts.ensure_for_text(ctx, &s.title);
                            self.lazy_fonts.ensure_for_text(ctx, &s.artist);
                            self.lazy_fonts.ensure_for_text(ctx, &s.album);
                        }
                        self.search_results = results;
                        let total = self.search_results.len();
                        let counts = SEARCH_CATALOGS
                            .into_iter()
                            .filter_map(|(platform, filter)| {
                                let n = self
                                    .search_results
                                    .iter()
                                    .filter(|s| s.platform == platform)
                                    .count();
                                (n > 0).then(|| format!("{} {n}", filter.label(lang)))
                            })
                            .collect::<Vec<_>>()
                            .join(" · ");
                        self.status_msg = match lang {
                            Lang::Zh => {
                                format!("「{}」· 共 {total} 首（{counts}）", self.last_query)
                            }
                            Lang::En => {
                                format!("\"{}\" · {total} tracks ({counts})", self.last_query)
                            }
                        };
                    }
                }
                BgMsg::AudioReady {
                    req_id,
                    song,
                    path,
                    via,
                } => {
                    if req_id == self.play_seq {
                        self.loading_audio = false;
                        self.current_via = via.clone();
                        self.error_msg = None;
                        self.status_msg = match lang {
                            Lang::Zh => {
                                format!("正在播放  {} - {}  [{}]", song.title, song.artist, via)
                            }
                            Lang::En => {
                                format!("Playing  {} - {}  [{}]", song.title, song.artist, via)
                            }
                        };
                        let id = self
                            .pending_stream
                            .take()
                            .map_or(0, |(g, _)| resolver::stream::id(g));
                        self.audio.play_file(path, self.saved.settings.volume, id);
                        self.cache_bytes = storage::maintain_cache(
                            self.saved.settings.cache_gb,
                            self.current_song.as_ref(),
                        );
                        if let Some(smtc) = &mut self.smtc {
                            smtc.set_metadata(
                                &song,
                                self.cover_path.as_deref(),
                                song.duration_secs as f64,
                            );
                        }
                    }
                }
                BgMsg::AudioError { req_id, error } => {
                    if req_id == self.play_seq {
                        self.loading_audio = false;
                        self.audio.stop();
                        self.pending_stream = None;
                        self.current_via = t(lang, "解析失败", "Failed").to_string();
                        self.error_msg = Some(error.clone());
                        self.status_msg = error;
                    }
                }
                BgMsg::CoverReady { key, bytes, path } => {
                    if self.cover_key.as_deref() == Some(&key) {
                        if let Ok(img) = image::load_from_memory(&bytes) {
                            let rgba = img.to_rgba8();
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let color_img = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                            self.cover_tex = Some(ctx.load_texture(
                                format!("cover_{key}"),
                                color_img,
                                TextureOptions::LINEAR,
                            ));
                        }
                        self.cover_path = Some(path);
                        if let (Some(smtc), Some(song)) = (&mut self.smtc, &self.current_song) {
                            let snap = self.audio.snapshot();
                            smtc.set_metadata(
                                song,
                                self.cover_path.as_deref(),
                                if snap.duration_secs > 0.0 {
                                    snap.duration_secs
                                } else {
                                    song.duration_secs as f64
                                },
                            );
                        }
                    }
                }
                BgMsg::LyricsReady { key, lines } => {
                    if self.lyrics_key.as_deref() == Some(&key) {
                        for l in &lines {
                            self.lazy_fonts.ensure_for_text(ctx, &l.text);
                            self.lazy_fonts.ensure_for_text(ctx, &l.translation);
                        }
                        self.lyrics = lines;
                    }
                }
                BgMsg::PlaylistProgress(done, total) => {
                    self.import_progress = Some((done, total));
                    self.status_msg = match lang {
                        Lang::Zh => format!("正在导入歌单… {done} / {total} 首"),
                        Lang::En => format!("Importing playlist… {done} / {total} tracks"),
                    };
                }
                BgMsg::PlaylistImported(res) => {
                    self.importing_playlist = false;
                    self.import_progress = None;
                    match res {
                        Ok(pl) => {
                            self.lazy_fonts.ensure_for_text(ctx, &pl.name);
                            for s in pl.songs.iter().take(200) {
                                self.lazy_fonts.ensure_for_text(ctx, &s.title);
                                self.lazy_fonts.ensure_for_text(ctx, &s.artist);
                            }
                            let count = pl.songs.len();
                            let name = pl.name.clone();
                            let id = pl.id.clone();
                            if let Some(pos) = self.saved.playlists.iter().position(|p| p.id == id)
                            {
                                self.saved.playlists[pos] = pl;
                            } else {
                                self.saved.playlists.insert(0, pl);
                            }
                            self.selected_playlist = Some(id);
                            self.playlist_input.clear();
                            self.error_msg = None;
                            self.persist();
                            self.status_msg = match lang {
                                Lang::Zh => format!("已导入歌单「{name}」（{count} 首）"),
                                Lang::En => format!("Imported \"{name}\" ({count} tracks)"),
                            };
                        }
                        Err(e) => {
                            self.error_msg = Some(e.clone());
                            self.status_msg = e;
                        }
                    }
                }
                BgMsg::QrKeyReady(res) => match res {
                    Ok(key) => {
                        let url = auth::qr_login_url(&key);
                        if let Some((dim, rgba)) = auth::render_qr_rgba(&url, 6, 2) {
                            let ci = ColorImage::from_rgba_unmultiplied([dim, dim], &rgba);
                            self.qr_tex = Some(ctx.load_texture(
                                format!("qr_{key}"),
                                ci,
                                TextureOptions::NEAREST,
                            ));
                        }
                        self.qr_unikey = Some(key);
                        self.qr_polling = true;
                        self.qr_last_poll = Instant::now();
                        self.qr_status_text = t(
                            lang,
                            "请使用手机 App 扫码登录",
                            "Scan with mobile app to sign in",
                        )
                        .to_string();
                    }
                    Err(e) => {
                        self.qr_status_text = e;
                        self.qr_polling = false;
                    }
                },
                BgMsg::QrCheckDone(key, status) => {
                    if self.qr_unikey.as_deref() != Some(key.as_str()) {
                        continue;
                    }
                    match status {
                        QrStatus::WaitingScan => {
                            self.qr_status_text =
                                t(lang, "等待扫码…", "Waiting for scan…").to_string();
                        }
                        QrStatus::WaitingConfirm => {
                            self.qr_status_text = t(
                                lang,
                                "已扫码，请在手机上确认登录",
                                "Scanned — confirm on your phone",
                            )
                            .to_string();
                        }
                        QrStatus::Expired => {
                            self.qr_polling = false;
                            self.qr_status_text = t(
                                lang,
                                "二维码已过期，请点击刷新",
                                "QR code expired — click Refresh",
                            )
                            .to_string();
                        }
                        QrStatus::RiskBlocked => {
                            self.qr_polling = false;
                            self.qr_status_text = t(
                                lang,
                                "触发安全验证 (8821)：请刷新重试，或直接粘贴下方 MUSIC_U Cookie 登录",
                                "Security check (8821): retry QR or paste MUSIC_U Cookie below",
                            )
                            .to_string();
                        }
                        QrStatus::Authorized { cookie } => {
                            self.qr_polling = false;
                            self.qr_status_text = t(
                                lang,
                                "登录成功，正在加载歌单…",
                                "Signed in, loading playlists…",
                            )
                            .to_string();
                            let tx = self.bg_tx.clone();
                            let ctx_c = ctx.clone();
                            thread::spawn(move || {
                                let res = auth::fetch_account(&cookie).and_then(|acc| {
                                    let lists = auth::fetch_user_playlists(acc.uid, &acc.cookie)?;
                                    Ok((acc, lists))
                                });
                                let _ = tx.send(BgMsg::AccountReady(res));
                                ctx_c.request_repaint();
                            });
                        }
                        QrStatus::Error(e) => {
                            self.qr_status_text = e;
                        }
                    }
                }
                BgMsg::AccountReady(res) => {
                    self.logging_in_cookie = false;
                    match res {
                        Ok((acc, lists)) => {
                            let name = acc.nickname.clone();
                            let n = lists.len();
                            self.saved.account = Some(acc);
                            self.remote_playlists = lists;
                            self.qr_open = false;
                            self.qr_unikey = None;
                            self.qr_tex = None;
                            self.qr_polling = false;
                            self.cookie_input.clear();
                            self.error_msg = None;
                            self.persist();
                            self.status_msg = match lang {
                                Lang::Zh => format!("已登录「{name}」，获取到 {n} 个歌单"),
                                Lang::En => format!("Signed in as \"{name}\", {n} playlists found"),
                            };
                        }
                        Err(e) => {
                            self.error_msg = Some(e.clone());
                            self.qr_status_text = e;
                        }
                    }
                }
                BgMsg::UserPlaylistsReady(res) => {
                    self.loading_remote_playlists = false;
                    match res {
                        Ok(lists) => {
                            self.remote_playlists = lists;
                        }
                        Err(e) => {
                            self.error_msg = Some(e);
                        }
                    }
                }
            }
        }
    }

    fn poll_qr(&mut self, ctx: &egui::Context) {
        if self.qr_open && self.qr_polling && self.qr_last_poll.elapsed() >= Duration::from_secs(2)
        {
            if let Some(key) = self.qr_unikey.clone() {
                self.qr_last_poll = Instant::now();
                let tx = self.bg_tx.clone();
                let ctx_c = ctx.clone();
                thread::spawn(move || {
                    let st = auth::check_qr_status(&key);
                    let _ = tx.send(BgMsg::QrCheckDone(key, st));
                    ctx_c.request_repaint();
                });
            }
        }
    }

    fn poll_smtc(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.smtc_rx.try_recv() {
            match ev {
                SmtcEvent::Play => self.audio.resume(),
                SmtcEvent::Pause => self.audio.pause(),
                SmtcEvent::Toggle => self.toggle_play_pause(ctx),
                SmtcEvent::Next => self.play_next(true, ctx),
                SmtcEvent::Prev => self.play_prev(ctx),
                SmtcEvent::Stop => self.stop_playback(),
                SmtcEvent::SeekBy(delta) => {
                    let snap = self.audio.snapshot();
                    let target = (snap.position_secs + delta).max(0.0);
                    self.audio.seek(target);
                }
                SmtcEvent::SetPosition(pos) => self.audio.seek(pos),
            }
        }
    }

    fn poll_tray_and_hotkeys(&mut self, ctx: &egui::Context) {
        let mut actions = Vec::new();
        if let Some(tray) = &self.tray {
            actions.extend(tray.poll());
        }
        actions.extend(self.hotkeys.poll());
        if actions.contains(&SystemAction::Quit) {
            self.persist();
            self.handle_system_action(SystemAction::Quit, ctx);
            return;
        }
        for act in actions {
            self.handle_system_action(act, ctx);
        }
    }

    fn sync_smtc(&mut self, snap: &crate::player::AudioSnapshot) {
        let Some(smtc) = &mut self.smtc else { return };
        let key = self
            .current_song
            .as_ref()
            .map(|s| s.unique_key())
            .unwrap_or_default();
        let next_state = (snap.is_playing, snap.is_paused, key);
        if next_state != self.last_smtc_state || self.last_smtc_sync.elapsed().as_secs_f32() >= 1.0
        {
            smtc.set_playback(snap.is_playing, snap.is_paused, snap.position_secs);
            self.last_smtc_state = next_state;
            self.last_smtc_sync = Instant::now();
        }
    }

    fn sync_native_lyrics(&mut self, ctx: &egui::Context, snap: &crate::player::AudioSnapshot) {
        let mut changed = false;
        for ev in self.lyrics_win.poll_events() {
            match ev {
                LyricsEvent::Prev => self.play_prev(ctx),
                LyricsEvent::Play => self.toggle_play_pause(ctx),
                LyricsEvent::Next => self.play_next(true, ctx),
                LyricsEvent::Translate => {
                    self.saved.settings.translate ^= true;
                    changed = true;
                }
                LyricsEvent::SubSize(d) => {
                    let s = &mut self.saved.settings;
                    s.sub_size = (s.sub_size + d).clamp(12., 36.);
                    changed = true;
                }
                LyricsEvent::Color | LyricsEvent::SubColor => {
                    let s = &mut self.saved.settings;
                    let c = if matches!(ev, LyricsEvent::Color) {
                        &mut s.color
                    } else {
                        &mut s.sub_color
                    };
                    let colors = [
                        [125, 184, 255],
                        [255, 255, 255],
                        [255, 215, 100],
                        [255, 152, 195],
                        [106, 240, 198],
                        [196, 166, 255],
                    ];
                    *c = colors[colors
                        .iter()
                        .position(|v| v == c)
                        .map_or(0, |i| (i + 1) % colors.len())];
                    changed = true;
                }
                LyricsEvent::Close => {
                    self.saved.settings.show_floating_lyrics = false;
                    changed = true;
                }
                LyricsEvent::ToggleLock => {
                    self.saved.settings.floating_lyrics_locked =
                        !self.saved.settings.floating_lyrics_locked;
                    changed = true;
                }
                LyricsEvent::SizeDelta(d) => {
                    self.saved.settings.floating_lyrics_size =
                        (self.saved.settings.floating_lyrics_size + d).clamp(16.0, 44.0);
                    changed = true;
                }
            }
        }
        if changed {
            self.persist();
        }

        let lang = self.lang();
        let active_idx = self
            .lyrics
            .iter()
            .rposition(|l| l.time_secs <= snap.position_secs + 0.25);

        let current = if let Some(line) = active_idx.and_then(|i| self.lyrics.get(i)) {
            line.text.clone()
        } else if let Some(song) = &self.current_song {
            if self.lyrics.is_empty() {
                format!("♪  {} - {}", song.title, song.artist)
            } else {
                format!("{} - {}", song.title, song.artist)
            }
        } else {
            t(lang, "等待播放…", "Waiting for playback…").to_string()
        };

        let next = active_idx
            .and_then(|i| self.lyrics.get(i + 1))
            .map(|l| l.text.clone())
            .unwrap_or_default();

        let s = &self.saved.settings;
        let next = if s.translate {
            active_idx
                .and_then(|i| self.lyrics.get(i))
                .filter(|l| !l.translation.is_empty())
                .map(|l| l.translation.clone())
                .unwrap_or(next)
        } else {
            next
        };
        self.lyrics_win.update(LyricsState {
            color: s.color,
            sub_color: s.sub_color,
            sub_size: s.sub_size,
            playing: snap.is_playing,
            translate: s.translate,
            visible: self.saved.settings.show_floating_lyrics,
            locked: self.saved.settings.floating_lyrics_locked,
            font_size: self.saved.settings.floating_lyrics_size,
            current,
            next,
            zh: lang == Lang::Zh,
        });
    }

    fn draw_wave(&self, ui: &mut egui::Ui, playing: bool, color: Color32, size: Vec2) {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let bars = 4usize;
        let gap = 2.5_f32;
        let bw = (rect.width() - gap * (bars - 1) as f32) / bars as f32;
        let t = self.start_instant.elapsed().as_secs_f32();
        for i in 0..bars {
            let phase = t * (4.2 + i as f32 * 0.9) + i as f32 * 1.7;
            let amp = if playing {
                0.28 + 0.72 * ((phase.sin() + 1.0) * 0.5)
            } else {
                0.22
            };
            let bh = (rect.height() * amp).max(3.0);
            let x = rect.min.x + i as f32 * (bw + gap);
            let y = rect.max.y - bh;
            ui.painter().rect_filled(
                Rect::from_min_size(egui::pos2(x, y), Vec2::new(bw, bh)),
                CornerRadius::same(2),
                color,
            );
        }
    }

    fn render_song_table(
        &mut self,
        ui: &mut egui::Ui,
        songs: &[Song],
        allow_remove: bool,
        pal: Pal,
        is_playing_audio: bool,
        ctx: &egui::Context,
    ) {
        let lang = self.lang();
        let current_key = self.current_song.as_ref().map(|s| s.unique_key());
        let mut play_idx: Option<usize> = None;
        let mut fav_song: Option<Song> = None;
        let mut save_idx = None;
        let mut remove_idx: Option<usize> = None;

        if songs.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(90.0);
                ui.painter();
                ui.label(
                    RichText::new("♪")
                        .size(44.0)
                        .color(pal.accent.linear_multiply(0.45)),
                );
                ui.add_space(10.0);
                let title = match self.nav {
                    NavTab::Search if self.searching => t(lang, "正在搜索…", "Searching…"),
                    NavTab::Search if !self.last_query.is_empty() => {
                        t(lang, "未找到歌曲", "No matching tracks")
                    }
                    _ => t(lang, "这里暂时没有歌曲", "No tracks here yet"),
                };
                ui.label(RichText::new(title).size(16.0).strong().color(pal.text));
                ui.add_space(4.0);
                let hint = match self.nav {
                    NavTab::Search if self.searching => "",
                    NavTab::Search if self.search_filter == SearchFilter::Open => t(
                        lang,
                        "试搜「钢琴」、Sunrise 或 Waiting",
                        "Try keynata, Sunrise or Waiting",
                    ),
                    NavTab::Cache => t(
                        lang,
                        "播放过的歌曲会自动缓存在这里",
                        "Played tracks are cached here",
                    ),
                    NavTab::Favorites => t(
                        lang,
                        "点击歌曲旁的爱心即可收藏",
                        "Use the heart beside a track to save it",
                    ),
                    NavTab::Queue => t(
                        lang,
                        "播放歌曲后会在这里显示队列",
                        "Start listening to fill your queue",
                    ),
                    NavTab::History => t(
                        lang,
                        "播放过的歌曲会显示在这里",
                        "Your recent tracks appear here",
                    ),
                    _ => t(
                        lang,
                        "输入歌名、歌手或专辑开始搜索",
                        "Search by title, artist or album",
                    ),
                };
                ui.label(RichText::new(hint).size(13.).color(pal.dim));
            });
            return;
        }

        let row_height = 42.0_f32;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_height, songs.len(), |ui, row_range| {
                for i in row_range {
                    let song = &songs[i];
                    let is_curr = current_key.as_deref() == Some(song.unique_key().as_str());
                    let is_fav = self.is_favorite(song);

                    let row_id = ui.make_persistent_id(("row", i, &song.id));
                    let hovered = ui.ctx().read_response(row_id).is_some_and(|r| r.hovered());
                    let bg = if is_curr {
                        pal.accent_soft
                    } else if hovered {
                        pal.row_hover
                    } else {
                        pal.island_alt
                    };

                    let frame = egui::Frame::new()
                        .fill(bg)
                        .corner_radius(CornerRadius::same(11))
                        .inner_margin(Margin::symmetric(12, 7));

                    let resp = frame
                        .show(ui, |ui| {
                            ui.set_height(24.0);
                            ui.horizontal(|ui| {
                                // Index or live mini wave
                                if is_curr {
                                    self.draw_wave(
                                        ui,
                                        is_playing_audio,
                                        pal.accent,
                                        Vec2::new(20.0, 14.0),
                                    );
                                    ui.add_space(6.0);
                                } else {
                                    let idx_rt = RichText::new(format!("{:>3}", i + 1))
                                        .size(12.0)
                                        .color(pal.faint);
                                    if ui
                                        .add_sized(
                                            [32.0, 22.0],
                                            egui::Button::new(idx_rt).frame(false),
                                        )
                                        .clicked()
                                    {
                                        play_idx = Some(i);
                                    }
                                }

                                badge(ui, song.platform, lang);
                                ui.add_space(6.0);

                                let avail = (ui.available_width() - 160.0).max(120.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(avail, 24.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let title_rt = RichText::new(&song.title)
                                            .size(13.5)
                                            .strong()
                                            .color(if is_curr { pal.accent } else { pal.text });
                                        ui.add(
                                            egui::Label::new(title_rt).truncate().selectable(false),
                                        );
                                        ui.add_space(10.0);
                                        let sub = if song.album.is_empty() {
                                            song.artist.clone()
                                        } else {
                                            format!("{}  ·  {}", song.artist, song.album)
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(sub).size(12.0).color(pal.dim),
                                            )
                                            .truncate()
                                            .selectable(false),
                                        );
                                    },
                                );

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if allow_remove
                                        && ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("×").size(14.0).color(pal.dim),
                                                )
                                                .frame(false),
                                            )
                                            .on_hover_text(t(lang, "移除", "Remove"))
                                            .clicked()
                                    {
                                        remove_idx = Some(i);
                                    }
                                    let heart = if is_fav {
                                        RichText::new("♥").color(Color32::from_rgb(235, 87, 98))
                                    } else {
                                        RichText::new("♡").color(pal.faint)
                                    };
                                    if ui
                                        .add(egui::Button::new(heart).frame(false))
                                        .on_hover_text(if is_fav {
                                            t(lang, "取消收藏", "Unfavorite")
                                        } else {
                                            t(lang, "收藏", "Favorite")
                                        })
                                        .clicked()
                                    {
                                        fav_song = Some(song.clone());
                                    }
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(song.format_duration())
                                            .size(12.0)
                                            .monospace()
                                            .color(pal.faint),
                                    );
                                });
                            });
                        })
                        .response;

                    let clicked = ui.interact(resp.rect, row_id, Sense::click());
                    clicked.context_menu(|ui| {
                        ui.set_min_width(184.);
                        ui.spacing_mut().button_padding = Vec2::new(10., 7.);
                        if ui.button(t(lang, "播放", "Play")).clicked() {
                            play_idx = Some(i);
                            ui.close_menu();
                        }
                        if ui
                            .button(if is_fav {
                                t(lang, "取消收藏", "Unfavorite")
                            } else {
                                t(lang, "收藏单曲", "Favorite")
                            })
                            .clicked()
                        {
                            fav_song = Some(song.clone());
                            ui.close_menu();
                        }
                        ui.separator();
                        if !matches!(song.platform, Platform::Local | Platform::Open) {
                            ui.menu_button(t(lang, "切换音源", "Switch source"), |ui| {
                                let rows = resolver::sources::rows(Some(song));
                                let mut choice = None;
                                if ui
                                    .selectable_label(
                                        !rows.iter().any(|r| r.selected),
                                        t(lang, "自动选择", "Automatic"),
                                    )
                                    .clicked()
                                {
                                    choice = Some(None)
                                }
                                ui.separator();
                                for r in rows {
                                    if !r.connected || !r.enabled {
                                        continue;
                                    }
                                    let mut name = source_label(lang, &r).to_owned();
                                    if r.last {
                                        name.push_str(t(lang, " · 上次成功", " · Last used"))
                                    }
                                    if ui
                                        .selectable_label(r.selected, name)
                                        .on_hover_text(source_status(lang, &r.status))
                                        .clicked()
                                    {
                                        choice = Some(Some(r.id))
                                    }
                                }
                                ui.separator();
                                ui.small(t(
                                    lang,
                                    "选择后重新播放，失败时自动切换",
                                    "Restart with this preference and fall back on failure",
                                ));
                                if let Some(id) = choice {
                                    match resolver::sources::choose(song, id) {
                                        Ok(()) => play_idx = Some(i),
                                        Err(e) => self.error_msg = Some(e),
                                    }
                                    ui.close_menu();
                                }
                            });
                            if ui
                                .button(t(lang, "在原平台打开", "Open on original platform"))
                                .clicked()
                            {
                                if let Err(message) = open_original(song, lang) {
                                    self.error_msg = Some(message.to_owned());
                                }
                                ui.close_menu();
                            }
                        }
                        if song.platform != Platform::Local || song.id.starts_with("peer://") {
                            let active = self.downloads.contains(&song.unique_key());
                            let caption = if active {
                                t(lang, "已加入下载队列", "Already queued").to_owned()
                            } else if song.id.starts_with("peer://") {
                                t(lang, "下载共享原文件", "Save shared original").to_owned()
                            } else {
                                format!(
                                    "{}    ·    {}",
                                    t(lang, "下载歌曲", "Download"),
                                    self.saved.settings.download_quality.label(lang)
                                )
                            };
                            if ui
                                .add_enabled(!active, egui::Button::new(caption))
                                .clicked()
                            {
                                save_idx = Some(i);
                                ui.close_menu();
                            }
                            if ui
                                .button(t(lang, "打开下载目录", "Open download folder"))
                                .clicked()
                            {
                                if !crate::downloads::open(&crate::downloads::location(
                                    &self.saved.settings.download_dir,
                                )) {
                                    self.download_notice = Some((
                                        t(lang, "无法打开下载目录", "Cannot open folder").into(),
                                        None,
                                    ));
                                }
                                ui.close_menu();
                            }
                        }
                        if allow_remove && self.nav != NavTab::Favorites {
                            ui.separator();
                            if ui
                                .button(t(lang, "从列表移除", "Remove from list"))
                                .clicked()
                            {
                                remove_idx = Some(i);
                                ui.close_menu();
                            }
                        }
                    });
                    if clicked.double_clicked() {
                        play_idx = Some(i);
                    }
                    ui.add_space(4.0);
                }
            });

        if let Some(i) = save_idx {
            let song = &songs[i];
            let settings = &self.saved.settings;
            if self
                .download_tx
                .send((
                    song.clone(),
                    settings.download_quality,
                    crate::downloads::location(&settings.download_dir),
                    lang,
                ))
                .is_ok()
            {
                self.downloads.insert(song.unique_key());
            } else {
                self.download_notice = Some((
                    t(lang, "下载服务不可用", "Download unavailable").into(),
                    None,
                ));
            }
        }
        if let Some(i) = play_idx {
            self.play_from_list(songs, i, ctx);
        }
        if let Some(s) = fav_song {
            self.toggle_favorite(&s);
        }
        if let Some(i) = remove_idx {
            match self.nav {
                NavTab::Queue => {
                    if i < self.queue.len() {
                        self.queue.remove(i);
                        self.upcoming = Default::default();
                        resolver::prewarm::cancel();
                        if let Some(ci) = self.current_index {
                            if i < ci {
                                self.current_index = Some(ci - 1);
                            } else if i == ci {
                                self.current_index = None;
                            }
                        }
                    }
                }
                NavTab::Favorites => {
                    if i < self.saved.favorites.len() {
                        self.saved.favorites.remove(i);
                        self.persist();
                    }
                }
                NavTab::History => {
                    if i < self.saved.history.len() {
                        self.saved.history.remove(i);
                        self.persist();
                    }
                }
                NavTab::Playlists => {
                    if let Some(pid) = &self.selected_playlist {
                        if let Some(pl) = self.saved.playlists.iter_mut().find(|p| p.id == *pid) {
                            if i < pl.songs.len() {
                                pl.songs.remove(i);
                                self.persist();
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn render_playlists(
        &mut self,
        ui: &mut egui::Ui,
        pal: Pal,
        is_playing_audio: bool,
        ctx: &egui::Context,
    ) {
        let lang = self.lang();

        section(ui, pal, t(lang, "在线导入", "Online import"));
        island_card(pal, 16).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("").size(18.).color(pal.accent));
                ui.label(
                    RichText::new(t(lang, "导入网易云歌单", "Import from NetEase"))
                        .size(15.)
                        .strong()
                        .color(pal.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(acc) = self.saved.account.clone() {
                        if pill_button(ui, pal, t(lang, "退出登录", "Sign Out"), false).clicked()
                        {
                            self.saved.account = None;
                            self.remote_playlists.clear();
                            self.qr_open = false;
                            self.persist();
                        }
                        if pill_button(
                            ui,
                            pal,
                            if self.loading_remote_playlists {
                                t(lang, "刷新中…", "Loading…")
                            } else {
                                t(lang, "刷新歌单", "Refresh")
                            },
                            false,
                        )
                        .clicked()
                        {
                            self.refresh_remote_playlists(ctx);
                        }
                        egui::Frame::new()
                            .fill(pal.accent_soft)
                            .corner_radius(CornerRadius::same(14))
                            .inner_margin(Margin::symmetric(10, 5))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "●  {}",
                                        acc.nickname.chars().take(10).collect::<String>()
                                    ))
                                    .size(12.0)
                                    .strong()
                                    .color(pal.accent),
                                );
                            });
                    } else if pill_button(ui, pal, t(lang, "扫码同步", "QR Sign In"), false)
                        .clicked()
                    {
                        self.start_qr_login(ctx);
                    }
                });
            });

            ui.add_space(10.0);
            // Manual link/ID input row
            ui.horizontal(|ui| {
                let w = ui.available_width() - if self.importing_playlist { 168. } else { 102. };
                let edit = egui::Frame::new()
                    .fill(pal.input)
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.add_sized(
                            [w - 24.0, 20.0],
                            egui::TextEdit::singleline(&mut self.playlist_input)
                                .frame(false)
                                .hint_text(t(
                                    lang,
                                    "粘贴歌单分享链接或输入歌单 ID",
                                    "Paste a share link or playlist ID",
                                )),
                        )
                    })
                    .inner;
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let import_lbl = if let Some((done, total)) = self.import_progress {
                    match lang {
                        Lang::Zh => format!("导入中 {done}/{total}"),
                        Lang::En => format!("{done}/{total}…"),
                    }
                } else if self.importing_playlist {
                    t(lang, "导入中…", "Importing…").to_string()
                } else {
                    t(lang, "导入歌单", "Import").to_string()
                };
                let btn = ui
                    .add_enabled_ui(
                        !self.importing_playlist && !self.playlist_input.trim().is_empty(),
                        |ui| pill_button(ui, pal, &import_lbl, true),
                    )
                    .inner
                    .clicked();
                if enter || btn {
                    let raw = self.playlist_input.clone();
                    self.import_playlist_id(raw, ctx);
                }
            });
        });

        // QR Code inline panel when active
        if self.qr_open && self.saved.account.is_none() {
            ui.add_space(10.0);
            egui::Frame::new()
                    .fill(pal.island_alt)
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(14))
                    .stroke(Stroke::new(1.0_f32, pal.line))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(tex) = &self.qr_tex {
                                ui.add(
                                    egui::Image::new((tex.id(), Vec2::splat(138.0)))
                                        .corner_radius(CornerRadius::same(10)),
                                );
                            } else {
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(138.0), Sense::hover());
                                ui.painter()
                                    .rect_filled(rect, CornerRadius::same(10), pal.track);
                                ui.painter().text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    "…",
                                    FontId::proportional(24.0),
                                    pal.dim,
                                );
                            }
                            ui.add_space(14.0);
                            ui.vertical(|ui| {
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new(&self.qr_status_text)
                                        .size(14.0)
                                        .strong()
                                        .color(pal.text),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(t(
                                        lang,
                                        "若扫码提示 8821 风控，可直接粘贴浏览器 Cookie (MUSIC_U) 登录：",
                                        "If QR shows 8821, paste browser Cookie (MUSIC_U) below:",
                                    ))
                                    .size(11.5)
                                    .color(pal.dim),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    let edit = egui::Frame::new()
                                        .fill(pal.input)
                                        .corner_radius(CornerRadius::same(10))
                                        .inner_margin(Margin::symmetric(10, 4))
                                        .show(ui, |ui| {
                                            ui.add_sized(
                                                [(ui.available_width()-140.).clamp(100.,240.), 18.0],
                                                egui::TextEdit::singleline(&mut self.cookie_input)
                                                    .password(true)
                                                    .frame(false)
                                                    .hint_text("MUSIC_U=..."),
                                            )
                                        })
                                        .inner;
                                    let enter = edit.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if pill_button(
                                        ui,
                                        pal,
                                        if self.logging_in_cookie {
                                            t(lang, "验证中…", "Checking…")
                                        } else {
                                            t(lang, "Cookie 登录", "Sign In")
                                        },
                                        true,
                                    )
                                    .clicked()
                                        || enter
                                    {
                                        self.start_cookie_login(ctx);
                                    }
                                });
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    if pill_button(
                                        ui,
                                        pal,
                                        t(lang, "刷新二维码", "Refresh QR"),
                                        false,
                                    )
                                    .clicked()
                                    {
                                        self.start_qr_login(ctx);
                                    }
                                    if pill_button(ui, pal, t(lang, "取消", "Cancel"), false)
                                        .clicked()
                                    {
                                        self.qr_open = false;
                                        self.qr_polling = false;
                                    }
                                });
                            });
                        });
                    });
        }

        // Account playlists chips (one-click import)
        if !self.remote_playlists.is_empty() {
            ui.add_space(10.0);
            ui.label(
                RichText::new(t(
                    lang,
                    "点击任意账号歌单即可一键导入：",
                    "Click any account playlist to import:",
                ))
                .size(12.0)
                .color(pal.dim),
            );
            ui.add_space(5.0);
            let mut import_remote: Option<String> = None;
            egui::ScrollArea::vertical()
                .id_salt("remote_lists")
                .max_height(100.)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for rp in &self.remote_playlists {
                            let tag = if rp.subscribed { "☆" } else { "+" };
                            let lbl = format!("{tag} {} ({})", rp.name, rp.track_count);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(lbl).size(12.0).color(pal.text),
                                    )
                                    .fill(pal.input)
                                    .stroke(Stroke::new(1.0_f32, pal.line))
                                    .corner_radius(CornerRadius::same(12)),
                                )
                                .on_hover_text(t(lang, "点击导入此歌单", "Click to import"))
                                .clicked()
                            {
                                import_remote = Some(rp.id.clone());
                            }
                        }
                    });
                });
            if let Some(rid) = import_remote {
                self.import_playlist_id(rid, ctx);
            }
        }

        ui.add_space(16.0);

        if self.saved.playlists.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(42.0);
                ui.label(RichText::new("").size(36.).color(pal.accent));
                ui.add_space(8.);
                ui.label(
                    RichText::new(t(
                        lang,
                        "还没有歌单，粘贴链接即可导入",
                        "No imported playlists yet",
                    ))
                    .size(15.0)
                    .color(pal.dim),
                );
            });
            return;
        }

        let mut delete_id: Option<String> = None;
        ui.horizontal_wrapped(|ui| {
            for pl in &self.saved.playlists {
                let sel = self.selected_playlist.as_deref() == Some(pl.id.as_str());
                let label = format!("{} ({})", pl.name, pl.songs.len());
                if seg_pill(ui, pal, sel, &label).clicked() {
                    self.selected_playlist = Some(pl.id.clone());
                }
            }
        });
        ui.add_space(8.0);

        let sel_pl = self
            .selected_playlist
            .as_ref()
            .and_then(|id| self.saved.playlists.iter().find(|p| p.id == *id))
            .cloned();

        if let Some(pl) = sel_pl {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [(ui.available_width() - 385.).max(90.), 26.],
                    egui::Label::new(RichText::new(&pl.name).size(15.0).strong().color(pal.text))
                        .truncate(),
                )
                .on_hover_text(&pl.name);
                ui.label(
                    RichText::new(match lang {
                        Lang::Zh => format!("{} 首", pl.songs.len()),
                        Lang::En => format!("{} tracks", pl.songs.len()),
                    })
                    .size(12.5)
                    .color(pal.dim),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill_button(ui, pal, t(lang, "删除", "Delete"), false).clicked() {
                        delete_id = Some(pl.id.clone());
                    }
                    let saved = self.saved.favorite_playlists.iter().any(|p| p.id == pl.id);
                    if pill_button(
                        ui,
                        pal,
                        if saved {
                            t(lang, "查看收藏", "View saved")
                        } else {
                            t(lang, "收藏歌单", "Save playlist")
                        },
                        false,
                    )
                    .on_hover_text(t(
                        lang,
                        "单独保存到我的收藏，保留原歌单",
                        "Save a separate copy in Favorites",
                    ))
                    .clicked()
                    {
                        if self.saved.collect_playlist(&pl) {
                            self.persist();
                        }
                        self.favorite_tab = 1;
                        self.favorite_selection = Some(pl.id.clone());
                        self.confirm_uncollect = false;
                        self.nav = NavTab::Favorites;
                    }
                    if pill_button(ui, pal, t(lang, "播放全部", "Play All"), true).clicked()
                        && !pl.songs.is_empty()
                    {
                        self.play_from_list(&pl.songs, 0, ctx);
                    }
                });
            });
            ui.add_space(6.0);
            self.render_song_table(ui, &pl.songs, true, pal, is_playing_audio, ctx);
        }

        if let Some(id) = delete_id {
            self.saved.playlists.retain(|p| p.id != id);
            self.selected_playlist = self.saved.playlists.first().map(|p| p.id.clone());
            self.persist();
        }
    }

    fn render_favorites(
        &mut self,
        ui: &mut egui::Ui,
        pal: Pal,
        playing: bool,
        ctx: &egui::Context,
    ) {
        let lang = self.lang();
        let singles = format!(
            "{}  {}",
            t(lang, "收藏单曲", "Tracks"),
            self.saved.favorites.len()
        );
        let groups = format!(
            "{}  {}",
            t(lang, "收藏歌单", "Playlists"),
            self.saved.favorite_playlists.len()
        );
        let before = self.favorite_tab;
        segments(ui, pal, &mut self.favorite_tab, &[&singles, &groups], 118.);
        if self.favorite_tab != before {
            self.confirm_uncollect = false;
        }
        ui.add_space(12.);
        if self.favorite_tab == 0 {
            let list = self.saved.favorites.clone();
            self.render_song_table(ui, &list, true, pal, playing, ctx);
            return;
        }
        if self.saved.favorite_playlists.is_empty() {
            ui.label(
                RichText::new(t(
                    lang,
                    "在「我的歌单」中点击「收藏歌单」，即可在这里单独保存整张歌单。",
                    "Save a playlist from Playlists to keep a separate copy here.",
                ))
                .color(pal.dim),
            );
            if pill_button(ui, pal, t(lang, "我的歌单", "Playlists"), true).clicked() {
                self.nav = NavTab::Playlists;
            }
            return;
        }
        let idx = self
            .saved
            .favorite_playlists
            .iter()
            .position(|p| Some(&p.id) == self.favorite_selection.as_ref())
            .unwrap_or(0);
        let mut selected = idx;
        island_card(pal, 14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("saved_playlists")
                    .width((ui.available_width() - 245.).max(140.))
                    .truncate()
                    .selected_text(&self.saved.favorite_playlists[idx].name)
                    .show_ui(ui, |ui| {
                        for (i, p) in self.saved.favorite_playlists.iter().enumerate() {
                            ui.selectable_value(
                                &mut selected,
                                i,
                                format!("{}  ·  {}", p.name, p.songs.len()),
                            );
                        }
                    });
                if selected != idx {
                    self.confirm_uncollect = false;
                }
                let pl = self.saved.favorite_playlists[selected].clone();
                self.favorite_selection = Some(pl.id.clone());
                ui.label(
                    RichText::new(format!("{} {}", pl.songs.len(), t(lang, "首", "tracks")))
                        .color(pal.dim),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill_button(ui, pal, t(lang, "移除", "Remove"), false).clicked() {
                        self.confirm_uncollect = true;
                    }
                    if pill_button(ui, pal, t(lang, "播放全部", "Play all"), true).clicked()
                        && !pl.songs.is_empty()
                    {
                        self.play_from_list(&pl.songs, 0, ctx);
                    }
                });
            });
        });
        if self.confirm_uncollect {
            let mut remove = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(t(
                    lang,
                    "仅移除此收藏副本，保留原歌单与收藏单曲。",
                    "Only the saved copy will be removed.",
                ));
                if pill_button(ui, pal, t(lang, "取消", "Cancel"), false).clicked() {
                    self.confirm_uncollect = false;
                }
                remove = pill_button(ui, pal, t(lang, "确认移除", "Remove copy"), true).clicked();
            });
            if remove {
                self.saved.favorite_playlists.remove(selected);
                self.confirm_uncollect = false;
                self.favorite_selection = None;
                self.persist();
                return;
            }
        }
        ui.add_space(8.);
        let songs = self.saved.favorite_playlists[selected].songs.clone();
        ui.push_id(("saved", selected), |ui| {
            self.render_song_table(ui, &songs, false, pal, playing, ctx)
        });
    }
    fn render_lyrics(&mut self, ui: &mut egui::Ui, snap: &crate::player::AudioSnapshot, pal: Pal) {
        let lang = self.lang();
        let Some(song) = self.current_song.clone() else {
            ui.vertical_centered(|ui| {
                ui.add_space(100.0);
                ui.label(
                    RichText::new("♪")
                        .size(48.0)
                        .color(pal.accent.linear_multiply(0.45)),
                );
                ui.add_space(10.0);
                ui.label(
                    RichText::new(t(lang, "尚未播放歌曲", "Nothing playing yet"))
                        .size(18.0)
                        .color(pal.dim),
                );
            });
            return;
        };

        ui.columns(2, |cols| {
            cols[0].vertical_centered(|ui| {
                ui.add_space(26.0);
                let side = 246.0;
                if let Some(tex) = &self.cover_tex {
                    egui::Frame::new()
                        .corner_radius(CornerRadius::same(22))
                        .stroke(Stroke::new(1.0_f32, pal.line))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Image::new((tex.id(), Vec2::splat(side)))
                                    .corner_radius(CornerRadius::same(22)),
                            );
                        });
                } else {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(22), pal.accent_soft);
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "♪",
                        FontId::proportional(76.0),
                        pal.accent,
                    );
                }
                ui.add_space(20.0);
                ui.label(
                    RichText::new(&song.title)
                        .size(21.0)
                        .strong()
                        .color(pal.text),
                );
                ui.add_space(4.0);
                ui.label(RichText::new(&song.artist).size(14.5).color(pal.dim));
                if !song.album.is_empty() {
                    ui.add_space(2.0);
                    ui.label(RichText::new(&song.album).size(12.5).color(pal.faint));
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 160.0).max(0.0) * 0.5);
                    badge(ui, song.platform, lang);
                    ui.label(RichText::new(&self.current_via).size(12.0).color(pal.dim));
                });
                ui.add_space(14.0);
                let fl = self.saved.settings.show_floating_lyrics;
                if pill_button(
                    ui,
                    pal,
                    if fl {
                        t(lang, "关闭桌面悬浮歌词", "Hide Floating Lyrics")
                    } else {
                        t(lang, "开启桌面悬浮歌词", "Show Floating Lyrics")
                    },
                    fl,
                )
                .clicked()
                {
                    self.saved.settings.show_floating_lyrics = !fl;
                    self.persist();
                }
            });

            let active_idx = self
                .lyrics
                .iter()
                .rposition(|l| l.time_secs <= snap.position_secs + 0.25);

            cols[1].vertical(|ui| {
                if self.lyrics.is_empty() {
                    ui.add_space(110.0);
                    ui.label(
                        RichText::new(t(lang, "暂无歌词", "No lyrics available"))
                            .size(15.0)
                            .color(pal.dim),
                    );
                    return;
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(26.0);
                        for (i, line) in self.lyrics.iter().enumerate() {
                            let is_active = active_idx == Some(i);
                            let rt = if is_active {
                                RichText::new(&line.text)
                                    .size(19.0)
                                    .strong()
                                    .color(pal.accent)
                            } else {
                                RichText::new(&line.text).size(14.5).color(pal.dim)
                            };
                            let resp = ui.add(egui::Button::new(rt).frame(false)).on_hover_text(t(
                                lang,
                                "点击跳转到此处",
                                "Click to seek",
                            ));
                            if resp.clicked() {
                                self.audio.seek(line.time_secs);
                            }
                            if self.saved.settings.translate && !line.translation.is_empty() {
                                ui.label(RichText::new(&line.translation).size(13.).color(pal.dim));
                            }
                            if is_active && snap.is_playing {
                                resp.scroll_to_me(Some(Align::Center));
                            }
                            ui.add_space(8.0);
                        }
                        ui.add_space(90.0);
                    });
            });
        });
    }

    fn render_cache_view(
        &mut self,
        ui: &mut egui::Ui,
        pal: Pal,
        is_playing_audio: bool,
        ctx: &egui::Context,
    ) {
        let lang = self.lang();
        let mut known = Vec::new();
        known.extend(self.saved.history.iter().cloned());
        known.extend(self.saved.favorites.iter().cloned());
        known.extend(self.queue.iter().cloned());
        for pl in self
            .saved
            .playlists
            .iter()
            .chain(&self.saved.favorite_playlists)
        {
            known.extend(pl.songs.iter().cloned());
        }
        let cached = storage::list_cached_songs(&known);

        let before = self.saved.settings.cache_gb;
        island_card(pal, 14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(t(lang, "缓存上限", "Cache limit"))
                        .strong()
                        .size(15.),
                );
                let gb = &mut self.saved.settings.cache_gb;
                let label = |n: u32| {
                    if n == 0 {
                        t(lang, "不限", "Unlimited").to_string()
                    } else {
                        format!("{n} GB")
                    }
                };
                egui::ComboBox::from_id_salt("capacity")
                    .selected_text(label(*gb))
                    .show_ui(ui, |ui| {
                        for n in [1, 2, 3, 4, 5, 8, 10, 15, 20, 30, 50, 100, 200, 500, 0] {
                            if ui.selectable_value(gb, n, label(n)).changed() && n > 0 {
                                self.cache_input = n;
                            }
                        }
                    });
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        t(lang, "已用", "Used"),
                        storage::format_bytes(self.cache_bytes)
                    ))
                    .color(pal.dim),
                )
                .on_hover_text(storage::cache_dir().display().to_string());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill_button(ui, pal, t(lang, "清空缓存", "Clear Cache"), false).clicked()
                    {
                        self.stop_playback();
                        storage::clear_audio_cache();
                        self.cache_bytes = storage::cache_total_bytes();
                        self.cover_tex = None;
                        self.cover_key = None;
                        self.status_msg = t(
                            lang,
                            "已清空本地音频和封面缓存",
                            "Cleared cached audio and covers",
                        )
                        .to_string();
                    }
                });
            });
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(t(lang, "自定义上限", "Custom limit"));
                ui.add(
                    egui::DragValue::new(&mut self.cache_input)
                        .range(1..=u32::MAX)
                        .suffix(" GB"),
                );
                if pill_button(ui, pal, t(lang, "应用", "Apply"), false).clicked() {
                    self.saved.settings.cache_gb = self.cache_input;
                }
            });
            ui.add_space(8.);
        });
        ui.add_space(10.);
        let gb = self.saved.settings.cache_gb;
        if before != gb {
            self.persist();
            self.cache_bytes = storage::maintain_cache(gb, self.current_song.as_ref());
        }
        if gb != 0 {
            ui.add(
                egui::ProgressBar::new(self.cache_bytes as f32 / (u64::from(gb) << 30) as f32)
                    .desired_height(5.)
                    .fill(pal.accent),
            );
            ui.label(
                RichText::new(t(
                    lang,
                    "超限时优先清理最早写入的音频与封面，保留当前歌曲。",
                    "Oldest audio and covers are removed first. Current track is kept.",
                ))
                .size(12.)
                .color(pal.dim),
            );
            ui.add_space(6.);
        }
        let songs: Vec<Song> = cached.into_iter().map(|(s, _, _)| s).collect();
        self.render_song_table(ui, &songs, false, pal, is_playing_audio, ctx);
    }

    fn render_eq(&mut self, ui: &mut egui::Ui, pal: Pal) {
        let lang = self.lang();
        let eq = &mut self.saved.settings.eq;
        let before = *eq;
        egui::ScrollArea::vertical()
            .id_salt("eq_panel")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    switch(ui, pal, &mut eq.enabled);
                    ui.label(t(lang, "启用均衡器", "Enable equalizer"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill_button(ui, pal, t(lang, "重置", "Reset"), false).clicked() {
                            eq.bands = [0; 10];
                            eq.preamp = 0;
                        }
                    });
                });
                ui.add_space(12.);
                ui.horizontal_wrapped(|ui| {
                    for (zh, en, bands) in [
                        ("平直", "Flat", [0; 10]),
                        ("流行", "Pop", [-1, 1, 2, 3, 3, 2, 1, 0, 1, 2]),
                        ("摇滚", "Rock", [5, 4, 2, 0, -2, -1, 2, 4, 5, 4]),
                        ("人声", "Vocal", [-3, -2, -1, 1, 3, 4, 3, 1, 0, -1]),
                        ("古典", "Classical", [3, 2, 1, 0, -1, 0, 1, 2, 3, 3]),
                        ("爵士", "Jazz", [3, 2, 1, 2, -1, -1, 0, 2, 3, 4]),
                        ("低音增强", "Bass", [6, 5, 4, 2, 0, 0, 0, 0, 0, 0]),
                    ] {
                        if seg_pill(ui, pal, eq.bands == bands, t(lang, zh, en)).clicked() {
                            eq.enabled = true;
                            eq.bands = bands;
                            eq.preamp = -bands.into_iter().max().unwrap();
                        }
                    }
                });
                ui.add_space(16.);
                island_card(pal, 16).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 4.;

                    let (rect, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 244.), Sense::hover());
                    let step = rect.width() / 10.;
                    let mid = rect.center().y;
                    let point = |i: usize, db: i8| {
                        egui::pos2(rect.left() + (i as f32 + 0.5) * step, mid - db as f32 * 7.5)
                    };
                    let p = ui.painter().clone();
                    for db in [-12, -6, 0, 6, 12] {
                        p.line_segment(
                            [point(0, db), point(9, db)],
                            Stroke::new(1.0_f32, if db == 0 { pal.faint } else { pal.line }),
                        );
                    }
                    let tint = if eq.enabled { pal.accent } else { pal.dim };
                    let mut focus = None;
                    for i in 0..10 {
                        let zone =
                            Rect::from_center_size(point(i, 0), Vec2::new(step * 0.84, 202.));
                        let resp = ui
                            .interact(zone, ui.id().with(("eq", i)), Sense::click_and_drag())
                            .on_hover_cursor(egui::CursorIcon::ResizeVertical);
                        let gain = &mut eq.bands[i];
                        if resp.hovered() || resp.dragged() {
                            focus = Some(i);
                        }
                        if resp.clicked() || resp.dragged() {
                            resp.request_focus();
                            if let Some(pos) = resp.interact_pointer_pos() {
                                *gain = ((mid - pos.y) / 7.5).round().clamp(-12., 12.) as i8;
                                eq.enabled = true;
                            }
                        }
                        if resp.double_clicked() {
                            *gain = 0;
                        }
                        if resp.has_focus() {
                            let delta = ui.input(|input| {
                                input.key_pressed(egui::Key::ArrowUp) as i8
                                    - input.key_pressed(egui::Key::ArrowDown) as i8
                            });
                            if delta != 0 {
                                *gain = (*gain + delta).clamp(-12, 12);
                                eq.enabled = true;
                            }
                        }
                        let center = point(i, 0);
                        p.rect_filled(
                            Rect::from_center_size(center, Vec2::new(5., 184.)),
                            3.,
                            pal.track,
                        );
                        p.line_segment([center, point(i, *gain)], Stroke::new(4.0_f32, tint));
                        p.text(
                            egui::pos2(center.x, rect.top() + 10.),
                            Align2::CENTER_CENTER,
                            format!("{:+}", gain),
                            FontId::proportional(14.),
                            tint,
                        );
                        p.text(
                            egui::pos2(center.x, rect.bottom() - 10.),
                            Align2::CENTER_CENTER,
                            [
                                "31", "63", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
                            ][i],
                            FontId::proportional(13.),
                            pal.text,
                        );
                    }
                    let curve: Vec<_> = eq
                        .bands
                        .iter()
                        .enumerate()
                        .map(|(i, g)| point(i, *g))
                        .collect();
                    p.add(egui::Shape::line(curve.clone(), Stroke::new(2.0_f32, tint)));
                    for (i, pos) in curve.into_iter().enumerate() {
                        if focus == Some(i) {
                            p.circle_filled(pos, 14., pal.accent_soft);
                        }
                        p.circle_filled(pos, 8., tint);
                        p.circle_filled(pos, 4.5, Color32::WHITE);
                    }
                    ui.add_space(14.);
                    ui.separator();
                    ui.add_space(8.);
                    ui.horizontal(|ui| {
                        ui.label(t(lang, "前置增益", "Preamp"));
                        ui.spacing_mut().slider_width = ui.available_width() * 0.52;
                        if ui
                            .add(egui::Slider::new(&mut eq.preamp, -12..=12).suffix(" dB"))
                            .changed()
                        {
                            eq.enabled = true;
                        }
                    });
                });
                ui.add_space(10.);
                ui.label(
                    RichText::new(t(
                        lang,
                        "频率单位 Hz   ·   增益 ±12 dB   ·   若出现失真，请降低前置增益。",
                        "Hz   ·   ±12 dB   ·   Lower the preamp if you hear distortion.",
                    ))
                    .size(12.)
                    .color(pal.dim),
                );
            });
        if before != *eq {
            *self.audio.eq.lock().unwrap() = *eq;
            self.persist();
        }
    }
    fn check_update(&mut self, ctx: &egui::Context, automatic: bool) {
        use crate::update::Status;
        if matches!(
            self.update_status,
            Status::Checking | Status::Downloading(_)
        ) {
            return;
        }
        self.next_update_check = Instant::now() + Duration::from_secs(86400);
        self.update_status = Status::Checking;
        let tx = self.bg_tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let status = crate::update::check();
            let _ = tx.send(if automatic {
                BgMsg::AutomaticCheck(status)
            } else {
                BgMsg::UpdateChecked(status)
            });
            ctx.request_repaint();
        });
    }
    fn finish_auto_check(&mut self, status: crate::update::Status) {
        use crate::update::Status;
        if self.update_status != Status::Checking {
            return;
        }
        if !self.saved.settings.auto_update_check {
            self.update_status = Status::Idle;
            return;
        }
        self.update_status = match status {
            Status::Available(tag) => {
                self.update_notice = true;
                #[cfg(windows)]
                if self.saved.settings.last_update_alert != tag
                    && self
                        .tray
                        .as_ref()
                        .is_some_and(|tray| tray.notify_release(&tag, self.lang()))
                {
                    self.saved.settings.last_update_alert = tag.clone();
                    self.persist();
                }
                Status::Available(tag)
            }
            Status::Failed | Status::NoRelease => {
                self.next_update_check = Instant::now() + Duration::from_secs(3600);
                Status::Idle
            }
            other => other,
        };
    }
    fn update_banner(&mut self, ui: &mut egui::Ui, pal: Pal) {
        if !self.update_notice
            || !self.saved.settings.auto_update_check
            || (self.nav == NavTab::Settings && self.settings_page == 0)
        {
            return;
        }
        let crate::update::Status::Available(tag) = &self.update_status else {
            return;
        };
        let lang = self.lang();
        let title = format!("{}  {tag}", t(lang, "发现新版本", "New release"));
        island_card(pal, 10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).strong().color(pal.accent));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill_button(ui, pal, t(lang, "查看更新", "View update"), true).clicked()
                    {
                        self.nav = NavTab::Settings;
                        self.settings_page = 0;
                        self.update_notice = false;
                    }
                    if pill_button(ui, pal, t(lang, "稍后", "Later"), false).clicked() {
                        self.update_notice = false;
                    }
                });
            });
        });
        ui.add_space(8.);
    }
    fn library_settings(&mut self, ui: &mut egui::Ui, pal: Pal, ctx: &egui::Context) {
        let lang = self.lang();
        section(ui, pal, t(lang, "音源管理", "Audio sources"));
        let (mut stream, mut buffer, mut smart) = resolver::sources::options();
        for (label, detail, on, off, value) in [
            (
                t(lang, "流式播放", "Stream playback"),
                t(
                    lang,
                    "识别格式和时长后先播放，完整校验后写入缓存",
                    "Start after checking the header and duration, cache after validation",
                ),
                "stream_on",
                "stream_off",
                &mut stream,
            ),
            (
                t(lang, "智能音源排序", "Adaptive source order"),
                t(
                    lang,
                    "参考近期速度与成功率，保留单曲首选",
                    "Use timing and success rates while respecting track choices",
                ),
                "smart_on",
                "smart_off",
                &mut smart,
            ),
        ] {
            if toggle_row(ui, pal, label, detail, value) {
                if let Err(e) = resolver::sources::change(0, if *value { on } else { off }) {
                    self.error_msg = Some(e)
                }
            }
        }
        let mut community = resolver::sources::sharing();
        if toggle_row(
            ui,
            pal,
            t(lang, "社区音源统计", "Community health"),
            t(
                lang,
                "与已配对设备交换测速汇总。公共 P2P 加速在「设备互联」中单独设置",
                "Paired peers only. Control public P2P separately in Devices.",
            ),
            &mut community,
        ) {
            if let Err(e) = resolver::sources::change(
                0,
                if community {
                    "community_on"
                } else {
                    "community_off"
                },
            ) {
                self.error_msg = Some(e)
            }
        }
        let mut warm = resolver::sources::warming();
        if toggle_row(
            ui,
            pal,
            t(lang, "预热下一首", "Prepare next track"),
            t(
                lang,
                "提前查询默认音源的播放地址",
                "Look up the next track on the default source",
            ),
            &mut warm,
        ) {
            if let Err(e) = resolver::sources::change(0, if warm { "warm_on" } else { "warm_off" })
            {
                self.error_msg = Some(e)
            }
        }
        if toggle_row(
            ui,
            pal,
            t(lang, "提前缓冲下一首", "Buffer next track"),
            t(
                lang,
                "曲末预取开头 256 KiB，需额外流量，开启时同时启用预热",
                "Fetch up to 256 KiB near the end. Uses data and enables prewarming.",
            ),
            &mut buffer,
        ) {
            if let Err(e) =
                resolver::sources::change(0, if buffer { "buffer_on" } else { "buffer_off" })
            {
                self.error_msg = Some(e)
            }
        }
        ui.label(RichText::new(t(lang,"优先使用单曲指定和上次成功的音源。公开目录会按歌名或歌手查询公有领域及 CC0 录音。","Track preferences and recent successes take priority. Public catalogs search by title or artist for public domain and CC0 audio.")).size(12.).color(pal.dim));
        let mut action = None;
        for (pos, r) in resolver::sources::rows(None).into_iter().enumerate() {
            let i = r.id;
            let name = source_label(lang, &r);
            let detail = if self.source_testing[i] {
                t(lang, "测试中…", "Testing…")
            } else {
                &r.status
            };
            let translated = source_status(lang, detail);
            setting_row(
                ui,
                pal,
                &format!("{}   {name}", pos + 1),
                &translated,
                |ui| {
                    let mut on = r.enabled;
                    switch(ui, pal, &mut on);
                    if on != r.enabled {
                        action = Some((i, if on { "enable" } else { "disable" }))
                    }
                    ui.add_space(5.);
                    ui.add_enabled_ui(r.connected && !self.source_testing[i] && r.enabled, |ui| {
                        if pill_button(ui, pal, t(lang, "测试", "Test"), false).clicked() {
                            self.source_testing[i] = true;
                            let tx = self.bg_tx.clone();
                            let repaint = ctx.clone();
                            thread::spawn(move || {
                                let result = resolver::sources::probe(i);
                                let _ = tx.send(BgMsg::SourceTest(i, result));
                                repaint.request_repaint();
                            });
                        }
                    });
                    if ui
                        .add_enabled(
                            pos + 1 < resolver::sources::COUNT,
                            egui::Button::new("↓").min_size(Vec2::splat(26.)),
                        )
                        .on_hover_text(t(lang, "下移", "Move down"))
                        .clicked()
                    {
                        action = Some((i, "down"))
                    }
                    if ui
                        .add_enabled(pos > 0, egui::Button::new("↑").min_size(Vec2::splat(26.)))
                        .on_hover_text(t(lang, "上移", "Move up"))
                        .clicked()
                    {
                        action = Some((i, "up"))
                    }
                },
            );
            if detail.contains("冷却") {
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
        ui.horizontal(|ui| {
            if pill_button(ui, pal, t(lang, "恢复默认顺序", "Reset order"), false).clicked() {
                action = Some((0, "reset"))
            }
            if pill_button(
                ui,
                pal,
                t(lang, "清除成功记录", "Clear recent choices"),
                false,
            )
            .clicked()
            {
                action = Some((0, "forget"))
            }
        });
        if let Some((id, op)) = action {
            if let Err(e) = resolver::sources::change(id, op) {
                self.error_msg = Some(e)
            }
        }
        ui.collapsing(
            t(
                lang,
                "音源诊断 · 本次运行（UTC）",
                "Source diagnostics · Current session (UTC)",
            ),
            |ui| {
                let log = resolver::sources::diagnostics(false);
                if log.is_empty() {
                    ui.weak(t(
                        lang,
                        "暂无记录，请先测试音源或播放歌曲。",
                        "Test a source or play a track to see details.",
                    ));
                } else {
                    ui.horizontal(|ui| {
                        if pill_button(ui, pal, t(lang, "复制记录", "Copy log"), false).clicked()
                        {
                            ctx.copy_text(log.clone())
                        }
                        if pill_button(ui, pal, t(lang, "清空记录", "Clear log"), false).clicked()
                        {
                            resolver::sources::diagnostics(true);
                        }
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("source-log")
                        .max_height(185.)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(
                                egui::Label::new(RichText::new(&log).size(12.).color(pal.dim))
                                    .wrap()
                                    .selectable(true),
                            );
                        });
                }
            },
        );
        section(
            ui,
            pal,
            t(lang, "曲库连接（可选）", "Library connections (optional)"),
        );
        for (i, name) in resolver::libraries::NAMES.iter().enumerate() {
            let connected = !resolver::libraries::address(i).is_empty();
            let mut action = None;
            ui.push_id(("library", i), |ui| {
                island_card(pal, 12).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.strong(if i==2 {t(lang,"自定义 HTTPS 曲库","Custom HTTPS library")}else{*name});
                        ui.label(
                            RichText::new(if connected {
                                t(lang, "已连接", "Connected")
                            } else {
                                t(lang, "未连接", "Not connected")
                            })
                            .color(if connected {
                                pal.accent
                            } else {
                                pal.dim
                            }),
                        );
                        if self.library_busy[i] {
                            ui.spinner();
                        }
                    });
                    if i==2{ui.small(t(lang,"填写授权曲库 JSON 地址。公开目录可留空令牌，个人曲库使用 Bearer 令牌。","Enter an authorized JSON catalog URL. Only private catalogs require a bearer token."));}
                    ui.add_enabled_ui(!self.library_busy[i], |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.library_url[i])
                                .desired_width(f32::INFINITY)
                                .hint_text(if i==2{"https://music.example.com/catalog.json"}else{"https://music.example.com"}),
                        );
                        ui.horizontal(|ui| {
                            let w = (ui.available_width() - 210.).max(100.);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.library_key[i])
                                    .password(true)
                                    .desired_width(w)
                                    .hint_text(if i == 0 {
                                        "OpenSubsonic API Key"
                                    } else if i==2{t(lang,"Bearer 令牌（可选）","Bearer token (optional)")} else {
                                        "Jellyfin Access Token"
                                    }),
                            );
                            if pill_button(ui, pal, t(lang, "测试并保存", "Connect"), true)
                                .clicked()
                            {
                                action = Some(true)
                            }
                            if connected
                                && pill_button(ui, pal, t(lang, "断开", "Remove"), false).clicked()
                            {
                                action = Some(false)
                            }
                        });
                    });
                    if !self.library_result[i].is_empty() {
                        ui.label(&self.library_result[i]);
                    }
                });
            });
            if let Some(add) = action {
                let mut key = std::mem::take(&mut self.library_key[i]);
                let url = if add {
                    self.library_url[i].trim().to_owned()
                } else {
                    key.clear();
                    String::new()
                };
                if add && (url.is_empty() || (i != 2 && key.trim().is_empty())) {
                    self.library_result[i] =
                        t(lang, "请输入地址和访问密钥", "Enter server URL and key").into();
                    continue;
                }
                self.library_busy[i] = true;
                self.library_result[i].clear();
                let tx = self.bg_tx.clone();
                let ctx = ctx.clone();
                thread::spawn(move || {
                    let res = crate::vault::change(i, &url, &key);
                    let _ = tx.send(BgMsg::Library(i, res));
                    ctx.request_repaint();
                });
            }
        }
    }
    fn render_settings(&mut self, ui: &mut egui::Ui, pal: Pal, ctx: &egui::Context) {
        let lang = self.lang();
        let tr = |zh, en| t(lang, zh, en);
        let mut tab = self.settings_page;
        segments(
            ui,
            pal,
            &mut tab,
            &[
                tr("常规", "General"),
                tr("外观", "Appearance"),
                tr("设备互联", "Devices"),
            ],
            82.,
        );
        self.settings_page = tab;
        ui.add_space(12.);
        egui::ScrollArea::vertical()
            .id_salt(("settings", tab))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.;
                if tab == 2 {
                    self.device_page(ui, pal, ctx);
                    return;
                }
                if tab == 1 {
                    self.appearance_page(ui, pal, ctx);
                    return;
                }
                section(ui, pal, tr("基本设置", "General"));
                use crate::update::{self, Status};
                let detail = match &self.update_status {
                    Status::Updated => tr("已更新并重启", "Updated and restarted").into(),
                    Status::Downloading(100) => {
                        tr("正在校验并准备重启…", "Verifying and restarting…").into()
                    }
                    Status::Downloading(pct) => format!("{} {pct}%", tr("正在下载", "Downloading")),
                    Status::InstallError(err) => {
                        use crate::installer::Failure::*;
                        match err {
                            Network => tr("下载失败，请稍后重试", "Download failed. Retry later."),
                            Signature => tr(
                                "签名校验失败，已取消更新",
                                "Signature invalid. Update canceled.",
                            ),
                            State => tr(
                                "无法保存数据，已取消更新",
                                "Could not save data. Update canceled.",
                            ),
                            Storage => tr(
                                "无法替换程序，请检查目录权限",
                                "Cannot replace app. Check permissions.",
                            ),
                            Restart => tr(
                                "新版启动失败，已恢复旧版",
                                "Startup failed. Previous version restored.",
                            ),
                        }
                        .to_string()
                    }
                    Status::Idle => {
                        tr("从 GitHub 检查稳定版本", "Check stable releases on GitHub").to_string()
                    }
                    Status::Checking => tr("正在连接 GitHub…", "Connecting to GitHub…").to_string(),
                    Status::Current => tr("已是最新版本", "Up to date").to_string(),
                    Status::Available(tag) => {
                        format!("{} {tag}", tr("发现新版本", "Update available"))
                    }
                    Status::Unconfigured => tr(
                        "尚未绑定 GitHub 发布仓库",
                        "No release repository configured",
                    )
                    .to_string(),
                    Status::NoRelease => {
                        tr("暂未找到公开版本", "No public release found").to_string()
                    }
                    Status::Failed => {
                        tr("检查失败，请稍后重试", "Check failed. Try again later.").to_string()
                    }
                };
                setting_row(
                    ui,
                    pal,
                    &format!("Rust Music  v{}", update::VERSION),
                    &detail,
                    |ui| {
                        if let Status::Available(tag) = &self.update_status {
                            if pill_button(ui, pal, tr("一键更新", "Update now"), true)
                                .on_hover_text(tr(
                                    "下载并校验后自动重启，保留歌单和设置",
                                    "Verify and restart with playlists and settings preserved",
                                ))
                                .clicked()
                            {
                                let tag = tag.clone();
                                self.update_status = Status::Downloading(0);
                                let tx = self.bg_tx.clone();
                                let ctx = ctx.clone();
                                thread::spawn(move || {
                                    let result = crate::installer::download(&tag, |n| {
                                        let _ =
                                            tx.send(BgMsg::UpdateChecked(Status::Downloading(n)));
                                        ctx.request_repaint();
                                    });
                                    let msg = match result {
                                        Ok(file) => BgMsg::UpdateReady(file),
                                        Err(err) => BgMsg::UpdateChecked(Status::InstallError(err)),
                                    };
                                    let _ = tx.send(msg);
                                    ctx.request_repaint();
                                });
                            }
                            return;
                        }
                        if matches!(self.update_status, Status::Downloading(_)) {
                            ui.spinner();
                            return;
                        }
                        let busy = self.update_status == Status::Checking;
                        if ui
                            .add_enabled_ui(!busy, |ui| {
                                pill_button(
                                    ui,
                                    pal,
                                    if busy {
                                        tr("检查中…", "Checking…")
                                    } else {
                                        tr("检查更新", "Check for updates")
                                    },
                                    !matches!(self.update_status, Status::Available(_)),
                                )
                            })
                            .inner
                            .clicked()
                        {
                            self.check_update(ctx, false);
                        }
                    },
                );

                if toggle_row(
                    ui,
                    pal,
                    tr("自动检查更新", "Automatically check for updates"),
                    tr(
                        "启动后及运行期间每天检查，发现新版时提醒",
                        "Check on startup and daily. Notify when available.",
                    ),
                    &mut self.saved.settings.auto_update_check,
                ) {
                    self.next_update_check = Instant::now() + Duration::from_secs(2);
                    self.update_notice = false;
                    self.persist();
                }
                self.library_settings(ui, pal, ctx);
                let mut language = (lang == Lang::En) as usize;
                setting_row(ui, pal, tr("语言", "Language"), "", |ui| {
                    segments(ui, pal, &mut language, &["简体中文", "English"], 89.)
                });
                let next = if language == 0 { Lang::Zh } else { Lang::En };
                if next != lang {
                    self.set_language(next);
                }
                let s = &mut self.saved.settings;
                let mut dirty = false;
                let values = [Quality::Q128k, Quality::Q320k, Quality::Flac];
                let mut idx = values.iter().position(|v| *v == s.quality).unwrap_or(1);
                setting_row(ui, pal, tr("默认音质", "Audio quality"), "", |ui| {
                    segments(ui, pal, &mut idx, &values.map(|v| v.label(lang)), 89.)
                });
                if s.quality != values[idx] {
                    s.quality = values[idx];
                    resolver::prewarm::cancel();
                    dirty = true;
                }
                ui.add_space(10.);
                section(ui, pal, tr("歌曲下载", "Downloads"));
                let mut q = values
                    .iter()
                    .position(|v| *v == s.download_quality)
                    .unwrap_or(1);
                setting_row(ui, pal, tr("下载音质", "Download quality"), "", |ui| {
                    segments(ui, pal, &mut q, &values.map(|v| v.label(lang)), 89.)
                });
                if values[q] != s.download_quality {
                    s.download_quality = values[q];
                    dirty = true;
                }
                let folder = crate::downloads::location(&s.download_dir);
                let path = folder.display().to_string();
                let chars = (ui.available_width() - 230.).max(80.) as usize / 12;
                let summary = if path.chars().count() > chars {
                    format!(
                        "…{}",
                        path.chars()
                            .skip(path.chars().count() - chars)
                            .collect::<String>()
                    )
                } else {
                    path.clone()
                };
                setting_row(
                    ui,
                    pal,
                    tr("下载目录", "Download folder"),
                    &summary,
                    |ui| {
                        if ui
                            .add_enabled_ui(!self.picking, |ui| {
                                pill_button(ui, pal, tr("更改目录", "Change"), true)
                            })
                            .inner
                            .on_hover_text(&path)
                            .clicked()
                        {
                            self.picking = true;
                            let tx = self.bg_tx.clone();
                            let dir = folder.clone();
                            let ctx = ctx.clone();
                            thread::spawn(move || {
                                let _ = tx.send(BgMsg::Folder(crate::downloads::pick(&dir)));
                                ctx.request_repaint();
                            });
                        }
                        if pill_button(ui, pal, tr("打开", "Open"), false)
                            .on_hover_text(&path)
                            .clicked()
                            && !crate::downloads::open(&folder)
                        {
                            self.download_notice =
                                Some((tr("无法打开下载目录", "Cannot open folder").into(), None));
                        }
                    },
                );
                ui.label(
                    RichText::new(tr(
                        "右击歌曲可下载有权保存的音频，实际音质取决于音源。",
                        "Right-click to save authorized tracks. Quality depends on the source.",
                    ))
                    .size(12.)
                    .color(pal.dim),
                );
                ui.add_space(10.);
                section(ui, pal, tr("桌面歌词", "Desktop lyrics"));
                dirty |= toggle_row(
                    ui,
                    pal,
                    tr("显示悬浮歌词", "Show floating lyrics"),
                    "",
                    &mut s.show_floating_lyrics,
                );
                dirty |= toggle_row(
                    ui,
                    pal,
                    tr("锁定歌词位置", "Lock position"),
                    "",
                    &mut s.floating_lyrics_locked,
                );
                dirty |= toggle_row(
                    ui,
                    pal,
                    tr("显示译文", "Translation"),
                    tr(
                        "没有译文时预览下一句",
                        "Preview the next line if unavailable",
                    ),
                    &mut s.translate,
                );
                for (label, size, color, range) in [
                    (
                        tr("原文字号与颜色", "Lyrics size and color"),
                        &mut s.floating_lyrics_size,
                        &mut s.color,
                        16.0..=44.0,
                    ),
                    (
                        tr("译文 / 下一句", "Translation / next line"),
                        &mut s.sub_size,
                        &mut s.sub_color,
                        12.0..=36.0,
                    ),
                ] {
                    setting_row(ui, pal, label, "", |ui| {
                        dirty |= ui.color_edit_button_srgb(color).changed();
                        ui.spacing_mut().slider_width = 158.;
                        dirty |= ui
                            .add(egui::Slider::new(size, range).integer().suffix(" px"))
                            .changed();
                    });
                }
                ui.add_space(10.);
                section(ui, pal, "Windows");
                if toggle_row(
                    ui,
                    pal,
                    tr("登录 Windows 时启动", "Start when I sign in to Windows"),
                    if self.startup_error {
                        tr(
                            "启动项更新失败，请检查权限",
                            "Could not update startup entry",
                        )
                    } else {
                        ""
                    },
                    &mut self.startup,
                ) {
                    self.startup_error = crate::appearance::set_startup(self.startup).is_err();
                    self.startup = crate::appearance::startup_enabled();
                }
                dirty |= toggle_row(
                    ui,
                    pal,
                    tr("关闭窗口时隐藏到托盘", "Minimize to tray on close"),
                    "",
                    &mut s.close_to_tray,
                );
                let count = self.hotkeys.active_count();
                let info = match lang {
                    Lang::Zh => format!("已注册 {count} 个快捷键"),
                    Lang::En => format!("{count} shortcuts registered"),
                };
                if toggle_row(
                    ui,
                    pal,
                    tr("全局快捷键", "Global hotkeys"),
                    &info,
                    &mut s.global_hotkeys,
                ) {
                    self.hotkeys.set_enabled(s.global_hotkeys);
                    dirty = true;
                }
                if dirty {
                    self.persist();
                }
                ui.label(
                    RichText::new(tr(
                        "Ctrl + Alt + P 播放 / 暂停    ← / → 切歌    L 桌面歌词    ↑ / ↓ 音量",
                        "Ctrl + Alt + P Play / Pause    ← / → Track    L Lyrics    ↑ / ↓ Volume",
                    ))
                    .size(12.)
                    .color(pal.dim),
                );
                if pill_button(ui, pal, tr("隐藏到托盘", "Hide to tray"), false).clicked() {
                    self.hide_to_tray(ctx);
                }
                ui.add_space(10.);
            });
    }
    fn appearance_page(&mut self, ui: &mut egui::Ui, pal: Pal, ctx: &egui::Context) {
        let lang = self.lang();
        let tr = |zh, en| t(lang, zh, en);
        let s = &mut self.saved.settings;
        let a = &mut s.appearance;
        let before = a.clone();
        let old_dark = s.dark_mode;
        section(ui, pal, tr("玻璃效果", "Glass effect"));
        let mut theme = if a.system { 2 } else { (!s.dark_mode) as usize };
        setting_row(ui, pal, tr("主题", "Theme"), "", |ui| {
            segments(
                ui,
                pal,
                &mut theme,
                &[
                    tr("深色", "Dark"),
                    tr("浅色", "Light"),
                    tr("跟随系统", "System"),
                ],
                76.,
            )
        });
        a.system = theme == 2;
        if !a.system {
            s.dark_mode = theme == 0;
        }
        let hint = match a.background {
            0 if !self.surface.live => tr(
                "系统未启用模糊，已回退到壁纸",
                "Blur unavailable, using wallpaper",
            ),
            1 if self.surface.image.is_none() && !self.surface.loading => tr(
                "未读取到壁纸，使用默认渐变",
                "Wallpaper unavailable, using gradient",
            ),
            _ => tr(
                "实时模糊后方内容，使用壁纸更省资源",
                "Live blur uses more resources",
            ),
        };
        setting_row(ui, pal, tr("背景", "Background"), hint, |ui| {
            segments(
                ui,
                pal,
                &mut a.background,
                &[
                    tr("实时", "Live"),
                    tr("壁纸", "Wallpaper"),
                    tr("纯色", "Solid"),
                ],
                if lang == Lang::Zh { 52. } else { 78. },
            )
        });
        setting_row(
            ui,
            pal,
            tr("着色强度", "Tint"),
            tr("调整玻璃的颜色浓度", "Adjust background density"),
            |ui| {
                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(220., 30.), Sense::click_and_drag());
                if let Some(pos) = resp.interact_pointer_pos() {
                    a.tint =
                        (((pos.x - rect.left()) / rect.width()).clamp(0., 1.) * 100.).round() as u8;
                }
                ui.painter().rect_filled(rect, 15., pal.input);
                let mut fill = rect;
                fill.set_width(rect.width() * a.tint.min(100) as f32 / 100.);
                ui.painter().rect_filled(fill, 15., pal.accent);
                resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                    .on_hover_text(format!("{}%", a.tint));
            },
        );
        let desc = match a.accent {
            0 => tr("自动从壁纸提取颜色", "Use wallpaper color"),
            1 => tr("跟随 Windows 强调色", "Windows accent"),
            _ => tr("自定义颜色", "Custom color"),
        };
        setting_row(ui, pal, tr("强调色", "Accent"), desc, |ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            for (i, c) in self.surface.colors.iter().copied().enumerate().rev() {
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(27.), Sense::click());
                if resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(match i {
                        0 => tr("壁纸取色", "Wallpaper"),
                        1 => "Windows",
                        _ => tr("选择颜色", "Select color"),
                    })
                    .clicked()
                {
                    a.accent = i;
                }
                ui.painter().circle_filled(rect.center(), 10., c);
                if i == a.accent {
                    ui.painter()
                        .circle_stroke(rect.center(), 13., Stroke::new(2.0_f32, pal.text));
                }
                if i < 2 {
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        if i == 0 { "A" } else { "W" },
                        FontId::proportional(11.),
                        Color32::WHITE,
                    );
                }
            }
        });
        let font_hint = if self.font_error {
            tr(
                "未找到可用字体，已保留原字体",
                "Font unavailable. Previous font kept.",
            )
        } else {
            tr(
                "输入已安装的字体名称，留空使用系统字体",
                "Installed font name, blank for default",
            )
        };
        setting_row(ui, pal, tr("字体", "Font"), font_hint, |ui| {
            egui::Frame::new()
                .fill(pal.input)
                .corner_radius(12)
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    let edit = ui.add_sized(
                        [184., 20.],
                        egui::TextEdit::singleline(&mut self.font_input)
                            .frame(false)
                            .hint_text("Segoe UI")
                            .char_limit(64),
                    );
                    if edit.lost_focus() {
                        let name = self.font_input.trim();
                        self.font_error = !self.lazy_fonts.custom(ctx, name);
                        if !self.font_error {
                            a.font = name.to_string();
                        }
                    }
                });
        });
        ui.add_space(9.);
        section(ui, pal, tr("动画", "Animation"));
        let mut style = a.smooth as usize;
        setting_row(ui, pal, tr("风格", "Style"), "", |ui| {
            segments(
                ui,
                pal,
                &mut style,
                &[tr("弹性", "Spring"), tr("平稳", "Smooth")],
                66.,
            )
        });
        a.smooth = style == 1;
        setting_row(ui, pal, tr("速度", "Speed"), "", |ui| {
            segments(
                ui,
                pal,
                &mut a.speed,
                &[tr("舒缓", "Slow"), tr("标准", "Normal"), tr("快速", "Fast")],
                66.,
            )
        });
        toggle_row(
            ui,
            pal,
            tr("滚动显示长标题", "Scroll long song titles"),
            "",
            &mut a.marquee,
        );
        ui.add_space(6.);
        if pill_button(ui, pal, tr("恢复默认外观", "Reset appearance"), false).clicked() {
            *a = Default::default();
            s.dark_mode = false;
            self.font_input.clear();
            self.font_error = false;
            self.lazy_fonts.custom(ctx, "");
        }
        if *a != before || s.dark_mode != old_dark {
            self.persist();
            ctx.request_repaint();
        }
    }
}

fn section(ui: &mut egui::Ui, pal: Pal, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(4.);
        ui.label(RichText::new(text).size(13.).strong().color(pal.dim));
    });
}
fn setting_row(
    ui: &mut egui::Ui,
    pal: Pal,
    label: &str,
    detail: &str,
    control: impl FnOnce(&mut egui::Ui),
) {
    let h = if detail.is_empty() { 44. } else { 56. };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
    ui.painter().rect_filled(rect, 14., pal.island_alt);
    let pos = rect.left_center() + Vec2::new(16., 0.);
    ui.painter().text(
        pos - Vec2::new(0., if detail.is_empty() { 0. } else { 9. }),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.5),
        pal.text,
    );
    if !detail.is_empty() {
        ui.painter().text(
            pos + Vec2::new(0., 10.),
            Align2::LEFT_CENTER,
            detail,
            FontId::proportional(11.5),
            pal.faint,
        );
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(label)
            .max_rect(rect.shrink2(Vec2::new(16., 4.)))
            .layout(Layout::right_to_left(Align::Center)),
    );
    control(&mut child);
}
fn segments(ui: &mut egui::Ui, pal: Pal, selected: &mut usize, labels: &[&str], w: f32) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(w * labels.len() as f32 + 6., 34.), Sense::hover());
    ui.painter().rect_filled(rect, 13., pal.input);
    for (i, label) in labels.iter().enumerate() {
        let btn = Rect::from_min_size(
            rect.min + Vec2::new(3. + i as f32 * w, 3.),
            Vec2::new(w, 28.),
        );
        let resp = ui
            .interact(btn, ui.id().with(("option", i)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            *selected = i;
        }
        if *selected == i || resp.hovered() {
            ui.painter().rect_filled(
                btn,
                10.,
                if *selected == i {
                    pal.island
                } else {
                    pal.row_hover
                },
            );
        }
        ui.painter().text(
            btn.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(13.),
            if *selected == i { pal.text } else { pal.dim },
        );
    }
}
fn toggle_row(ui: &mut egui::Ui, pal: Pal, label: &str, detail: &str, value: &mut bool) -> bool {
    let old = *value;
    setting_row(ui, pal, label, detail, |ui| switch(ui, pal, value));
    old != *value
}
fn switch(ui: &mut egui::Ui, pal: Pal, value: &mut bool) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(42., 24.), Sense::click());
    if resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        *value = !*value;
    }
    let x = ui.ctx().animate_bool_with_time_and_easing(
        ui.id().with("switch"),
        *value,
        ui.style().animation_time,
        if ui.data(|d| {
            d.get_temp::<bool>(egui::Id::new("motion_smooth"))
                .unwrap_or(false)
        }) {
            smooth
        } else {
            spring
        },
    );
    ui.painter()
        .rect_filled(rect, 12., if *value { pal.accent } else { pal.track });
    ui.painter().circle_filled(
        rect.left_center() + Vec2::new(12. + 18. * x, 0.),
        9.,
        Color32::WHITE,
    );
}
fn smooth(x: f32) -> f32 {
    x * x * (3. - 2. * x)
}
fn spring(x: f32) -> f32 {
    1. + 2.7 * (x - 1.).powi(3) + 1.7 * (x - 1.).powi(2)
}
fn resize_edges(ui: &mut egui::Ui, rect: Rect) {
    use egui::{CursorIcon::*, ResizeDirection::*};
    let Some(pos) = ui.ctx().pointer_hover_pos() else {
        return;
    };
    let dx = if pos.x < rect.left() + 5. {
        -1
    } else if pos.x > rect.right() - 5. {
        1
    } else {
        0
    };
    let dy = if pos.y < rect.top() + 5. {
        -1
    } else if pos.y > rect.bottom() - 5. {
        1
    } else {
        0
    };
    let (edge, cursor) = match (dx, dy) {
        (-1, -1) => (NorthWest, ResizeNwSe),
        (1, 1) => (SouthEast, ResizeNwSe),
        (1, -1) => (NorthEast, ResizeNeSw),
        (-1, 1) => (SouthWest, ResizeNeSw),
        (0, -1) => (North, ResizeVertical),
        (0, 1) => (South, ResizeVertical),
        (-1, 0) => (West, ResizeHorizontal),
        (1, 0) => (East, ResizeHorizontal),
        _ => return,
    };
    ui.ctx().set_cursor_icon(cursor);
    if ui.input(|i| i.pointer.primary_pressed()) {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::BeginResize(edge));
    }
}
fn song_title(ui: &mut egui::Ui, title: &str, pal: Pal, scroll: bool, speed: usize) {
    let font = FontId::proportional(13.5);
    let galley = ui
        .painter()
        .layout_no_wrap(title.to_owned(), font, pal.text);
    let width = ui.available_width();
    if !scroll || galley.size().x <= width {
        ui.add(egui::Label::new(RichText::new(title).size(13.5).color(pal.text)).truncate());
        return;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, galley.size().y), Sense::hover());
    let length = galley.size().x + 36.;
    let time = ui.input(|i| i.time);
    let start = ui.data_mut(|d| *d.get_temp_mut_or_insert_with(ui.id().with(title), || time));
    let x =
        (((time - start) as f32 * [28., 45., 68.][speed.min(2)]) % (length + 48.) - 48.).max(0.);
    let painter = ui.painter_at(rect);
    for offset in [-x, length - x] {
        painter.galley(rect.min + Vec2::new(offset, 0.), galley.clone(), pal.text);
    }
    ui.ctx().request_repaint_after(Duration::from_millis(25));
}

impl eframe::App for MusicApp {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.; 4]
    }
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.smtc.is_none() {
            self.smtc = Some(SmtcController::new(frame, self.smtc_tx.clone()));
        }

        if self.inbox_check.elapsed() >= Duration::from_millis(240) {
            self.inbox_check = Instant::now();
            if let Some(paths) = crate::local::pending() {
                if paths.is_empty() {
                    self.show_main_window(ctx)
                } else {
                    self.open_files(Some(paths), ctx)
                }
            }
        }
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect::<Vec<_>>()
        });
        if !dropped.is_empty() {
            self.open_files(Some(dropped), ctx)
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::O)) {
            self.open_files(None, ctx)
        }
        self.poll_tray_and_hotkeys(ctx);
        if self.force_quit {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            ctx.request_repaint();
            return;
        }
        if ctx.input(|i| i.viewport().close_requested())
            && self.tray.is_some()
            && self.saved.settings.close_to_tray
            && !self.force_quit
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
        }

        self.poll_background(ctx);
        if self.saved.settings.auto_update_check
            && Instant::now() >= self.next_update_check
            && matches!(
                self.update_status,
                crate::update::Status::Idle
                    | crate::update::Status::Current
                    | crate::update::Status::Failed
                    | crate::update::Status::NoRelease
                    | crate::update::Status::Updated
                    | crate::update::Status::Available(_)
            )
        {
            self.check_update(ctx, true);
        }
        if self.force_quit {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        self.poll_qr(ctx);
        self.poll_smtc(ctx);

        if let Some((generation, old)) = self.pending_stream {
            let id = resolver::stream::id(generation);
            if id != old {
                self.pending_stream = Some((generation, id));
                let lang = self.lang();
                if id != 0 {
                    self.audio.early(
                        id,
                        self.saved.settings.volume,
                        self.current_song.as_ref().map_or(0, |s| s.duration_secs),
                    );
                    self.current_via = t(lang, "流式播放", "Streaming").into();
                    self.status_msg = t(
                        lang,
                        "正在播放，后台继续缓冲和校验",
                        "Streaming and validating audio",
                    )
                    .into();
                    self.loading_audio = false;
                } else {
                    self.audio.stop();
                    self.loading_audio = true;
                    self.current_via = t(lang, "重新解析…", "Retrying…").into();
                }
            }
        }
        let snap = self.audio.snapshot();
        if snap.is_playing
            && !snap.finished
            && !self.loading_audio
            && self.saved.settings.play_mode != PlayMode::SingleLoop
        {
            if let Some(i) = self.current_index {
                self.upcoming.tick(
                    &self.queue,
                    i,
                    self.saved.settings.play_mode == PlayMode::Shuffle,
                    self.saved.settings.quality,
                    snap.position_secs as u64,
                    snap.duration_secs as u64,
                );
            }
        }
        if snap.finished {
            self.audio.clear_finished();
            if self.pending_stream.is_none() {
                self.play_next(false, ctx);
            }
        }
        self.sync_smtc(&snap);

        if self.last_cache_check.elapsed().as_secs() >= 15 {
            self.cache_bytes =
                storage::maintain_cache(self.saved.settings.cache_gb, self.current_song.as_ref());
            self.last_cache_check = Instant::now();
        }

        self.sync_native_lyrics(ctx, &snap);
        self.lazy_fonts.ensure_for_text(ctx, &self.search_input);

        let lang = self.lang();
        let a = &self.saved.settings.appearance;
        let dark = if a.system {
            ctx.system_theme()
                .map_or(self.saved.settings.dark_mode, |theme| {
                    theme == egui::Theme::Dark
                })
        } else {
            self.saved.settings.dark_mode
        };
        self.surface.update(ctx, frame, a.background);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("motion_smooth"), a.smooth));
        let mut pal = palette(dark);
        let accent = self.surface.colors[a.accent.min(9)];
        let accent = if a.accent == 0 {
            accent.lerp_to_gamma(pal.accent, 0.54)
        } else {
            accent
        };
        pal.accent = if dark {
            accent.lerp_to_gamma(Color32::WHITE, 0.25)
        } else {
            accent
        };
        if self.chrome_dark_synced != Some(dark) {
            apply_theme(ctx, dark);
        }
        if (ctx.style().animation_time - a.duration()).abs() > 0.001 {
            ctx.style_mut(|style| style.animation_time = a.duration());
        }

        // Sync native Win10/Win11 titlebar theme & Win11 rounded corners
        if self.chrome_dark_synced != Some(dark)
            && win_platform::apply_main_window_chrome("Rust Music", dark)
        {
            self.chrome_dark_synced = Some(dark);
        }

        // The header, navigation and content share one continuous backdrop.
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let outer = ui.max_rect();
                // Minimized Windows viewports can briefly report a zero-sized client area.
                if outer.width() < 480. || outer.height() < 280. {
                    return;
                }
                let a = &self.saved.settings.appearance;
                let strength = a.tint.min(100) as f32 / 100.;
                let bg = if dark {
                    Color32::from_rgb(34, 35, 42)
                } else {
                    Color32::from_rgb(230, 230, 237)
                };
                if self.surface.live {
                    ui.painter()
                        .rect_filled(outer, 0., bg.gamma_multiply(0.55 + strength * 0.44));
                } else if a.background == 2 {
                    ui.painter()
                        .rect_filled(outer, 0., pal.canvas.lerp_to_gamma(bg, strength));
                } else {
                    ui.painter().rect_filled(outer, 0., pal.canvas);
                    if let Some(tex) = &self.surface.image {
                        ui.painter().image(
                            tex.id(),
                            outer,
                            Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                            Color32::WHITE.gamma_multiply(0.13 - 0.10 * strength),
                        );
                    }
                    let mut mesh = egui::Mesh::default();
                    for (pos, color) in [
                        (outer.left_top(), bg),
                        (outer.right_top(), bg),
                        (outer.right_bottom(), pal.accent_soft),
                        (outer.left_bottom(), pal.accent_soft),
                    ] {
                        mesh.colored_vertex(pos, color.gamma_multiply(0.15 + strength * 0.35));
                    }
                    mesh.add_triangle(0, 1, 2);
                    mesh.add_triangle(0, 2, 3);
                    ui.painter().add(mesh);
                }
                let divider = outer.left() + 210.;
                let dock_rect = Rect::from_min_max(
                    egui::pos2(outer.left() + 10., outer.bottom() - 82.),
                    outer.max - Vec2::splat(10.),
                );
                let side_rect = Rect::from_min_max(
                    outer.min + Vec2::new(6., 59.),
                    egui::pos2(divider - 12., dock_rect.top() - 6.),
                );
                let main_rect = Rect::from_min_max(
                    outer.min + Vec2::new(235., 60.),
                    egui::pos2(outer.right() - 19., dock_rect.top() - 12.),
                );
                ui.painter().line_segment(
                    [
                        egui::pos2(divider, outer.top() + 7.),
                        egui::pos2(divider, dock_rect.top() - 10.),
                    ],
                    Stroke::new(1.0_f32, pal.line),
                );
                let header = Rect::from_min_size(
                    outer.min + Vec2::new(5., 5.),
                    Vec2::new(outer.width() - 145., 47.),
                );
                let drag =
                    ui.interact(header, ui.id().with("drag_window"), Sense::click_and_drag());
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                if drag.drag_started() {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                }
                for (i, icon) in ["", if maximized { "" } else { "" }, ""]
                    .iter()
                    .enumerate()
                {
                    let center =
                        egui::pos2(outer.right() - 32. - 40. * i as f32, outer.top() + 28.);
                    let rect = Rect::from_center_size(center, Vec2::new(38., 32.));
                    let resp = ui.interact(rect, ui.id().with(("chrome", i)), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            9.,
                            if i == 0 {
                                Color32::from_rgb(209, 63, 75)
                            } else {
                                pal.row_hover
                            },
                        );
                    }
                    ui.painter().text(
                        center,
                        Align2::CENTER_CENTER,
                        *icon,
                        FontId::proportional(11.),
                        if resp.hovered() && i == 0 {
                            Color32::WHITE
                        } else {
                            pal.dim
                        },
                    );
                    if resp.clicked() {
                        ctx.send_viewport_cmd(match i {
                            0 => ViewportCommand::Close,
                            1 => ViewportCommand::Maximized(!maximized),
                            _ => ViewportCommand::Minimized(true),
                        });
                    }
                }
                if !maximized {
                    resize_edges(ui, outer);
                }
                let logo_rect =
                    Rect::from_min_size(outer.min + Vec2::new(12., 13.), Vec2::splat(30.));
                ui.painter().image(
                    self.brand_logo.id(),
                    logo_rect,
                    Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                    Color32::WHITE,
                );
                ui.painter().text(
                    outer.min + Vec2::new(51., 28.),
                    Align2::LEFT_CENTER,
                    "Rust Music",
                    FontId::proportional(15.5),
                    pal.text,
                );
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(side_rect)
                        .layout(Layout::top_down(Align::LEFT)),
                    |ui| {
                        let items = [
                            (NavTab::Search, "", "聚合搜索", "Search"),
                            (NavTab::Lyrics, "", "同步歌词", "Lyrics"),
                            (NavTab::Playlists, "", "我的歌单", "Playlists"),
                            (NavTab::Queue, "", "播放队列", "Queue"),
                            (NavTab::Favorites, "", "我的收藏", "Favorites"),
                            (NavTab::History, "", "最近播放", "History"),
                            (NavTab::Equalizer, "", "均衡器", "Equalizer"),
                            (NavTab::Cache, "", "本地缓存", "Cache"),
                            (NavTab::Settings, "", "设置", "Settings"),
                        ];
                        ui.spacing_mut().item_spacing.y = 4.;
                        let row = (ui.available_height() / items.len() as f32 - 4.).clamp(1., 36.);
                        for (i, (tab, icon, zh, en)) in items.into_iter().enumerate() {
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), row),
                                Sense::click(),
                            );
                            if resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                self.nav = tab;
                            }
                            let active = self.nav == tab;
                            let id = ui.id().with(("nav", i));
                            let x = ctx.animate_bool_with_time_and_easing(
                                id,
                                active,
                                a.duration(),
                                if a.smooth { smooth } else { spring },
                            );
                            if active {
                                ui.painter().text(
                                    outer.min + Vec2::new(235., 28.),
                                    Align2::LEFT_CENTER,
                                    t(lang, zh, en),
                                    FontId::proportional(20.),
                                    pal.text,
                                );
                            }
                            let highlight = rect.shrink2(Vec2::new(3. * (1. - x), 0.));
                            if x > 0.001 {
                                ui.painter().rect_stroke(
                                    highlight,
                                    11.,
                                    Stroke::new(2.0_f32, pal.accent.gamma_multiply(x.min(1.))),
                                    StrokeKind::Inside,
                                );
                            } else if ui.rect_contains_pointer(rect) {
                                ui.painter().rect_filled(rect, 11., pal.row_hover);
                            }
                            ui.painter().text(
                                rect.left_center() + Vec2::new(19., 0.),
                                Align2::CENTER_CENTER,
                                icon,
                                FontId::proportional(15.),
                                if active { pal.accent } else { pal.dim },
                            );
                            ui.painter().text(
                                rect.left_center() + Vec2::new(39., 0.),
                                Align2::LEFT_CENTER,
                                t(lang, zh, en),
                                FontId::proportional(13.5),
                                pal.text,
                            );
                        }
                    },
                );
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(main_rect)
                        .layout(Layout::top_down(Align::LEFT)),
                    |ui| {
                        ui.set_clip_rect(main_rect.expand(2.));
                        if self.nav == NavTab::Search {
                            ui.horizontal(|ui| {
                                let input_w = (ui.available_width() - 97.).max(120.);

                                let edit = egui::Frame::new()
                                    .fill(pal.island_alt)
                                    .corner_radius(CornerRadius::same(16))
                                    .inner_margin(Margin::symmetric(12, 6))
                                    .show(ui, |ui| {
                                        ui.add_sized(
                                            [input_w - 24.0, 20.0],
                                            egui::TextEdit::singleline(&mut self.search_input)
                                                .frame(false)
                                                .hint_text(t(
                                                    lang,
                                                    "搜索歌曲、歌手或专辑",
                                                    "Search music",
                                                )),
                                        )
                                    })
                                    .inner;
                                let enter = edit.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                ui.add_space(6.0);
                                if pill_button(
                                    ui,
                                    pal,
                                    if self.searching {
                                        t(lang, "…", "…")
                                    } else {
                                        t(lang, "搜索", "Search")
                                    },
                                    true,
                                )
                                .clicked()
                                    || enter
                                {
                                    self.start_search(ctx);
                                }
                            });
                            ui.add_space(8.);
                            ui.horizontal_wrapped(|ui| {
                                for f in std::iter::once(SearchFilter::All)
                                    .chain(SEARCH_CATALOGS.map(|(_, filter)| filter))
                                {
                                    let selected = self.search_filter == f;
                                    if seg_pill(ui, pal, selected, f.label(lang)).clicked() {
                                        self.search_filter = f;
                                        if self.search_input.trim().is_empty() {
                                            self.search_seq += 1;
                                            self.searching = false;
                                            self.last_query.clear();
                                            self.search_results.clear();
                                        } else {
                                            self.start_search(ctx);
                                        }
                                    }
                                }
                            });
                            let hint = match self.search_filter {
                                SearchFilter::Open => t(
                                    lang,
                                    "ccMixter 的独立音乐、美国国会图书馆的历史录音与 Keynata Commons 的 CC0 生成器乐",
                                    "Independent music from ccMixter, Library of Congress recordings and CC0 generated instrumentals from Keynata Commons",
                                ),
                                SearchFilter::All => t(
                                    lang,
                                    "搜索 5 个目录，播放取决于授权和可用音源。",
                                    "Search 5 catalogs. Playback depends on licensing and source availability.",
                                ),
                                _ => t(
                                    lang,
                                    "播放取决于授权和可用音源。",
                                    "Playback depends on licensing and source availability.",
                                ),
                            };
                            ui.label(RichText::new(hint).size(12.).color(pal.dim));
                            ui.add_space(12.);
                        }
                        if let Some((msg, dir)) = self.download_notice.clone() {
                            egui::Frame::new()
                                .fill(pal.accent_soft)
                                .corner_radius(12.)
                                .inner_margin(Margin::symmetric(12, 5))
                                .show(ui, |ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.small_button("×").clicked() {
                                            self.download_notice = None;
                                        }
                                        if let Some(path) = dir {
                                            if pill_button(
                                                ui,
                                                pal,
                                                t(lang, "打开目录", "Open folder"),
                                                false,
                                            )
                                            .clicked()
                                            {
                                                crate::downloads::open(&path);
                                            }
                                        }
                                        if self.downloads.len() > 1 {
                                            ui.label(format!(
                                                "{} {}",
                                                t(lang, "队列", "Queue"),
                                                self.downloads.len()
                                            ));
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&msg).size(13.).color(pal.text),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(msg);
                                    });
                                });
                            ui.add_space(6.);
                        }
                        self.update_banner(ui, pal);
                        if let Some(err) = self.error_msg.clone().or_else(|| snap.error.clone()) {
                            egui::Frame::new()
                                .fill(Color32::from_rgba_unmultiplied(235, 87, 87, 30))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::symmetric(12, 7))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!("⚠  {err}"))
                                            .size(12.5)
                                            .color(Color32::from_rgb(235, 95, 95)),
                                    );
                                });
                            ui.add_space(8.0);
                        } else if self.nav == NavTab::Search && !self.search_results.is_empty()
                            || self.importing_playlist
                        {
                            ui.label(RichText::new(&self.status_msg).size(12.0).color(pal.dim));
                            ui.add_space(6.0);
                        }

                        match self.nav {
                            NavTab::Search => {
                                let list = self.search_results.clone();
                                self.render_song_table(ui, &list, false, pal, snap.is_playing, ctx);
                            }
                            NavTab::Lyrics => {
                                self.render_lyrics(ui, &snap, pal);
                            }
                            NavTab::Playlists => {
                                self.render_playlists(ui, pal, snap.is_playing, ctx);
                            }
                            NavTab::Queue => {
                                ui.horizontal(|ui| {
                                    if pill_button(
                                        ui,
                                        pal,
                                        t(lang, "打开本地音乐", "Open audio files"),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        self.open_files(None, ctx)
                                    }
                                    ui.label(
                                        RichText::new(t(
                                            lang,
                                            "Ctrl + O   或将音乐文件拖到窗口",
                                            "Ctrl + O   or drop files here",
                                        ))
                                        .size(12.)
                                        .color(pal.dim),
                                    );
                                });
                                ui.add_space(8.);
                                let list = self.queue.clone();
                                self.render_song_table(ui, &list, true, pal, snap.is_playing, ctx);
                            }
                            NavTab::Favorites => {
                                self.render_favorites(ui, pal, snap.is_playing, ctx);
                            }
                            NavTab::History => {
                                let list = self.saved.history.clone();
                                self.render_song_table(ui, &list, true, pal, snap.is_playing, ctx);
                            }
                            NavTab::Cache => {
                                self.render_cache_view(ui, pal, snap.is_playing, ctx);
                            }
                            NavTab::Equalizer => self.render_eq(ui, pal),
                            NavTab::Settings => {
                                self.render_settings(ui, pal, ctx);
                            }
                        }
                    },
                );

                // ── Bottom Floating Pill Dock (Smooth-inspired) ──
                paint_island(ui, dock_rect, pal, 16);
                let inner_dock = dock_rect.shrink2(Vec2::new(16.0, 9.0));
                let left_w = 270.0_f32;
                let right_w = 196.0_f32;
                let center_x = inner_dock.min.x + left_w + 10.0;
                let right_x = (inner_dock.max.x - right_w).max(center_x + 220.0);
                let left_rect = Rect::from_min_max(
                    inner_dock.min,
                    egui::pos2(inner_dock.min.x + left_w, inner_dock.max.y),
                );
                let center_rect = Rect::from_min_max(
                    egui::pos2(center_x, inner_dock.min.y),
                    egui::pos2(right_x - 10.0, inner_dock.max.y),
                );
                let right_rect =
                    Rect::from_min_max(egui::pos2(right_x, inner_dock.min.y), inner_dock.max);

                // Left: Cover + Track + Wave
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(left_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        let side = 50.0;
                        if let Some(tex) = &self.cover_tex {
                            if ui
                                .add(
                                    egui::Image::new((tex.id(), Vec2::splat(side)))
                                        .corner_radius(CornerRadius::same(12))
                                        .sense(Sense::click()),
                                )
                                .on_hover_text(t(lang, "查看歌词", "Lyrics"))
                                .clicked()
                            {
                                self.nav = NavTab::Lyrics;
                            }
                        } else {
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::splat(side), Sense::click());
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(12), pal.accent_soft);
                            ui.painter().text(
                                rect.center(),
                                Align2::CENTER_CENTER,
                                "♪",
                                FontId::proportional(24.0),
                                pal.accent,
                            );
                            if resp.clicked() {
                                self.nav = NavTab::Lyrics;
                            }
                        }

                        ui.add_space(10.0);
                        ui.vertical(|ui| {
                            ui.set_max_width(left_w - side - 16.0);
                            if let Some(song) = &self.current_song {
                                song_title(
                                    ui,
                                    &song.title,
                                    pal,
                                    self.saved.settings.appearance.marquee,
                                    self.saved.settings.appearance.speed,
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&song.artist).size(12.0).color(pal.dim),
                                    )
                                    .truncate(),
                                );
                                ui.horizontal(|ui| {
                                    badge(ui, song.platform, lang);
                                    if snap.is_playing {
                                        self.draw_wave(ui, true, pal.accent, Vec2::new(16.0, 11.0));
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&self.current_via)
                                                .size(11.0)
                                                .color(pal.faint),
                                        )
                                        .truncate(),
                                    );
                                });
                            } else {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(t(lang, "准备就绪", "Ready"))
                                        .strong()
                                        .color(pal.text),
                                );
                                ui.label(
                                    RichText::new(t(
                                        lang,
                                        "双击任意歌曲开始播放",
                                        "Double-click a track to play",
                                    ))
                                    .size(11.5)
                                    .color(pal.dim),
                                );
                            }
                        });
                    },
                );

                // Center: Transport + Sleek Seek Capsule
                let center_w = center_rect.width().max(120.0);
                let top_c = Rect::from_min_max(
                    center_rect.min,
                    egui::pos2(center_rect.max.x, center_rect.min.y + 34.0),
                );
                let bot_c = Rect::from_min_max(
                    egui::pos2(center_rect.min.x, center_rect.min.y + 36.0),
                    center_rect.max,
                );

                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(top_c)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        let pad = ((center_w - 156.0) * 0.5).max(0.0);
                        ui.add_space(pad);
                        if ui
                            .add_sized(
                                [32.0, 28.0],
                                egui::Button::new(RichText::new("⏮").size(14.0).color(pal.text))
                                    .frame(false),
                            )
                            .on_hover_text(t(lang, "上一首", "Previous"))
                            .clicked()
                        {
                            self.play_prev(ctx);
                        }
                        let play_lbl = if self.loading_audio {
                            "…"
                        } else if snap.is_playing {
                            "⏸"
                        } else {
                            "▶"
                        };
                        if ui
                            .add_sized(
                                [38.0, 32.0],
                                egui::Button::new(
                                    RichText::new(play_lbl)
                                        .size(14.5)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(pal.accent)
                                .corner_radius(CornerRadius::same(16)),
                            )
                            .on_hover_text(t(lang, "播放 / 暂停", "Play / Pause"))
                            .clicked()
                        {
                            self.toggle_play_pause(ctx);
                        }
                        if ui
                            .add_sized(
                                [32.0, 28.0],
                                egui::Button::new(RichText::new("⏭").size(14.0).color(pal.text))
                                    .frame(false),
                            )
                            .on_hover_text(t(lang, "下一首", "Next"))
                            .clicked()
                        {
                            self.play_next(true, ctx);
                        }
                        if ui
                            .add_sized(
                                [28.0, 28.0],
                                egui::Button::new(
                                    RichText::new(match self.saved.settings.play_mode {
                                        PlayMode::ListLoop => "↻",
                                        PlayMode::SingleLoop => "①",
                                        PlayMode::Shuffle => "⇄",
                                    })
                                    .color(pal.dim),
                                )
                                .frame(false),
                            )
                            .on_hover_text(self.saved.settings.play_mode.label(lang))
                            .clicked()
                        {
                            self.saved.settings.play_mode = self.saved.settings.play_mode.next();
                            self.upcoming = Default::default();
                            resolver::prewarm::cancel();
                            self.persist();
                        }
                    },
                );

                let total = if snap.duration_secs > 0.0 {
                    snap.duration_secs
                } else {
                    self.current_song
                        .as_ref()
                        .map(|s| s.duration_secs as f64)
                        .unwrap_or(0.0)
                };
                let mut pos = self.seeking_pos.unwrap_or(snap.position_secs);
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(bot_c)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        ui.label(
                            RichText::new(fmt_secs(pos))
                                .size(11.0)
                                .monospace()
                                .color(pal.faint),
                        );
                        let slider_w = (center_w - 94.0).max(80.0);
                        ui.spacing_mut().slider_width = slider_w;
                        let r = custom_progress_bar(ui, &mut pos, total.max(1.0), pal);
                        if r.dragged() {
                            self.seeking_pos = Some(pos);
                        }
                        if r.drag_stopped() {
                            self.audio.seek(pos);
                            self.seeking_pos = None;
                        } else if r.clicked() {
                            self.audio.seek(pos);
                        }
                        ui.label(
                            RichText::new(if total > 0.0 {
                                fmt_secs(total)
                            } else {
                                "--:--".to_owned()
                            })
                                .size(11.0)
                                .monospace()
                                .color(pal.faint),
                        );
                    },
                );

                // Right: Lyrics / Float / Volume
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(right_rect)
                        .layout(Layout::right_to_left(Align::Center)),
                    |ui| {
                        let mut vol = self.saved.settings.volume;
                        ui.spacing_mut().slider_width = 76.0;
                        if ui
                            .add(egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false))
                            .changed()
                        {
                            self.saved.settings.volume = vol;
                            self.audio.set_volume(vol);
                            self.persist();
                        }
                        ui.label(
                            RichText::new(if vol <= 0.01 { "🔇" } else { "🔊" }).color(pal.dim),
                        );
                        if seg_pill(
                            ui,
                            pal,
                            self.saved.settings.show_floating_lyrics,
                            t(lang, "桌", "Float"),
                        )
                        .on_hover_text(t(lang, "桌面悬浮歌词", "Floating Lyrics"))
                        .clicked()
                        {
                            self.saved.settings.show_floating_lyrics =
                                !self.saved.settings.show_floating_lyrics;
                            self.persist();
                        }
                        if seg_pill(ui, pal, self.nav == NavTab::Lyrics, t(lang, "词", "Lyr"))
                            .on_hover_text(t(lang, "歌词视图", "Lyrics View"))
                            .clicked()
                        {
                            self.nav = if self.nav == NavTab::Lyrics {
                                NavTab::Search
                            } else {
                                NavTab::Lyrics
                            };
                        }
                    },
                );
            });

        let interval = if snap.is_playing
            || self.loading_audio
            || self.searching
            || self.importing_playlist
            || self.saved.settings.show_floating_lyrics
            || self.qr_polling
        {
            Duration::from_millis(80)
        } else if self.hidden_to_tray || self.saved.settings.global_hotkeys || self.tray.is_some() {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(500)
        };
        ctx.request_repaint_after(interval);
    }
}

fn paint_island(ui: &egui::Ui, rect: Rect, pal: Pal, radius: u8) {
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius), pal.island_alt);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(1.0_f32, pal.line),
        StrokeKind::Inside,
    );
}

fn island_card(pal: Pal, radius: u8) -> egui::Frame {
    egui::Frame::new()
        .fill(pal.island_alt)
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin::same(14))
        .stroke(Stroke::new(1.0_f32, pal.line))
}

fn pill_button(ui: &mut egui::Ui, pal: Pal, label: &str, primary: bool) -> egui::Response {
    let fill = if primary { pal.accent } else { pal.input };
    let text_col = if primary && pal.canvas.r() < 100 {
        Color32::from_rgb(10, 18, 39)
    } else if primary {
        Color32::WHITE
    } else {
        pal.text
    };
    let prev = ui.spacing().button_padding;
    ui.spacing_mut().button_padding = Vec2::new(14.0, 5.0);
    let resp = ui.add(
        egui::Button::new(RichText::new(label).size(12.5).strong().color(text_col))
            .fill(fill)
            .stroke(if primary {
                Stroke::NONE
            } else {
                Stroke::new(1.0_f32, pal.line)
            })
            .corner_radius(CornerRadius::same(14))
            .min_size(Vec2::new(36.0, 28.0)),
    );
    ui.spacing_mut().button_padding = prev;
    resp
}

fn seg_pill(ui: &mut egui::Ui, pal: Pal, active: bool, label: &str) -> egui::Response {
    let prev = ui.spacing().button_padding;
    ui.spacing_mut().button_padding = Vec2::new(10.0, 4.0);
    let resp = ui.add(
        egui::Button::new(RichText::new(label).size(12.0).strong().color(if active {
            pal.accent
        } else {
            pal.dim
        }))
        .fill(if active {
            pal.accent_soft
        } else {
            Color32::TRANSPARENT
        })
        .corner_radius(CornerRadius::same(12)),
    );
    ui.spacing_mut().button_padding = prev;
    resp
}

fn custom_progress_bar(ui: &mut egui::Ui, value: &mut f64, max: f64, pal: Pal) -> egui::Response {
    let width = ui.spacing().slider_width;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 16.0), Sense::click_and_drag());
    let frac = (*value / max.max(1.0)).clamp(0.0, 1.0) as f32;
    if (resp.clicked() || resp.dragged()) && rect.width() > 0.0 {
        if let Some(pos) = resp.interact_pointer_pos() {
            let f = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0) as f64;
            *value = f * max;
        }
    }
    let bar_h = if resp.hovered() || resp.dragged() {
        6.0
    } else {
        4.0
    };
    let bar_rect = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), bar_h));
    ui.painter()
        .rect_filled(bar_rect, CornerRadius::same(3), pal.track);
    let fill_w = (bar_rect.width() * frac).max(if frac > 0.0 { 4.0 } else { 0.0 });
    let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_h));
    ui.painter()
        .rect_filled(fill_rect, CornerRadius::same(3), pal.accent);
    if resp.hovered() || resp.dragged() || frac > 0.0 {
        let kx = bar_rect.min.x + bar_rect.width() * frac;
        let kr = if resp.hovered() || resp.dragged() {
            6.0
        } else {
            4.5
        };
        ui.painter()
            .circle_filled(egui::pos2(kx, bar_rect.center().y), kr, pal.accent);
    }
    resp
}

struct LazyFonts {
    defs: egui::FontDefinitions,
    jp_loaded: bool,
    kr_loaded: bool,
    order: Vec<String>,
}

impl LazyFonts {
    fn new() -> Self {
        Self {
            defs: egui::FontDefinitions::default(),
            jp_loaded: false,
            kr_loaded: false,
            order: Vec::new(),
        }
    }

    fn push_file(&mut self, key: &str, path: &str) -> bool {
        if let Ok(bytes) = std::fs::read(path) {
            self.defs
                .font_data
                .insert(key.to_owned(), egui::FontData::from_owned(bytes).into());
            self.order.push(key.to_owned());
            true
        } else {
            false
        }
    }

    fn custom(&mut self, ctx: &egui::Context, name: &str) -> bool {
        let bytes = if name.is_empty() {
            None
        } else {
            let Some(bytes) = crate::appearance::font(name) else {
                return false;
            };
            Some(bytes)
        };
        self.order.retain(|k| k != "user");
        self.defs.font_data.remove("user");
        if let Some(data) = bytes {
            self.defs
                .font_data
                .insert("user".into(), egui::FontData::from_owned(data).into());
            self.order.insert(0, "user".into());
        }
        self.rebuild(ctx);
        true
    }
    fn rebuild(&self, ctx: &egui::Context) {
        let mut defs = self.defs.clone();
        if !self.order.is_empty() {
            let prop = defs
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default();
            for key in self.order.iter().rev() {
                prop.insert(0, key.clone());
            }
            let mono = defs
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default();
            for key in &self.order {
                mono.push(key.clone());
            }
        }
        ctx.set_fonts(defs);
    }

    /// Startup base set: Simplified Chinese + accented Latin (Spanish/Portuguese/etc.) + symbols.
    /// Heavy Japanese (~13 MB) and Korean (~13 MB) fonts are loaded lazily only when encountered!
    fn init_base(&mut self, ctx: &egui::Context) {
        self.push_file("icons", r"C:\Windows\Fonts\segmdl2.ttf");
        self.push_file("cjk_sc", r"C:\Windows\Fonts\msyh.ttc");
        self.push_file("latin_ext", r"C:\Windows\Fonts\segoeui.ttf");
        self.push_file("symbols", r"C:\Windows\Fonts\seguisym.ttf");
        self.rebuild(ctx);
    }

    fn ensure_for_text(&mut self, ctx: &egui::Context, text: &str) {
        if self.jp_loaded && self.kr_loaded {
            return;
        }
        let mut need_jp = false;
        let mut need_kr = false;
        for ch in text.chars() {
            let c = ch as u32;
            if !self.jp_loaded && ((0x3040..=0x30FF).contains(&c) || (0x31F0..=0x31FF).contains(&c))
            {
                need_jp = true;
            }
            if !self.kr_loaded
                && ((0xAC00..=0xD7AF).contains(&c)
                    || (0x1100..=0x11FF).contains(&c)
                    || (0x3130..=0x318F).contains(&c))
            {
                need_kr = true;
            }
            if (need_jp || self.jp_loaded) && (need_kr || self.kr_loaded) {
                break;
            }
        }
        let mut changed = false;
        if need_jp && !self.jp_loaded {
            self.jp_loaded = self.push_file("cjk_jp", r"C:\Windows\Fonts\YuGothM.ttc")
                || self.push_file("cjk_jp", r"C:\Windows\Fonts\YuGothR.ttc");
            changed |= self.jp_loaded;
        }
        if need_kr && !self.kr_loaded {
            self.kr_loaded = self.push_file("cjk_kr", r"C:\Windows\Fonts\malgun.ttf");
            changed |= self.kr_loaded;
        }
        if changed {
            self.rebuild(ctx);
        }
    }
}

fn apply_theme(ctx: &egui::Context, dark: bool) {
    let theme = if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);
    let pal = palette(dark);
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.override_text_color = None;
    visuals.widgets.noninteractive.fg_stroke.color = pal.text;
    visuals.widgets.inactive.fg_stroke.color = pal.text;
    visuals.selection.bg_fill = pal.accent;
    visuals.window_corner_radius = CornerRadius::same(14);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(10);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(10);
    visuals.widgets.active.corner_radius = CornerRadius::same(10);
    ctx.set_visuals_of(theme, visuals);
}

fn open_original(song: &Song, lang: Lang) -> Result<(), &'static str> {
    use windows::{
        core::{w, HSTRING},
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };

    let Some(url) = song.official_url().filter(|u| u.starts_with("https://")) else {
        return Err(t(
            lang,
            "这首歌没有可用的原平台链接",
            "No original platform link is available for this track",
        ));
    };
    // Pass the model's allowlisted URL directly to the registered HTTPS handler.
    let page = HSTRING::from(url);
    let result = unsafe { ShellExecuteW(None, w!("open"), &page, None, None, SW_SHOWNORMAL) };
    if result.0 <= 32 {
        return Err(t(
            lang,
            "无法打开原平台，请检查默认浏览器",
            "Could not open the original platform. Check your default browser.",
        ));
    }
    Ok(())
}

fn source_label(lang: Lang, row: &resolver::sources::Row) -> &'static str {
    match row.id {
        0 => t(lang, "星海在线解析", "Xinghai"),
        6 => t(lang, "自定义 HTTPS 曲库", "Custom HTTPS library"),
        _ => row.name,
    }
}

fn source_status(lang: Lang, detail: &str) -> String {
    if lang == Lang::Zh {
        return detail.to_owned();
    }
    detail
        .replace("冷却中", "Cooling down")
        .replace(" 秒", " s")
        .replace("连接正常", "Reachable")
        .replace("接口可达", "endpoints reachable")
        .replace("目录可达", "Catalog reachable")
        .replace("连接失败", "Unavailable")
        .replace("播放可用", "Ready")
        .replace("未测试", "Not tested")
        .replace("无匹配录音", "No match")
        .replace("未连接", "Not connected")
        .replace("已停用", "Disabled")
        .replace("等待重试", "Retry available")
        .replace("请求失败", "Request failed")
        .replace("社区 1 台", "1 paired device")
        .replace("社区 ", "")
        .replace(" 台", " paired devices")
        .replace("暂无成功", "No successes yet")
}

fn badge(ui: &mut egui::Ui, p: Platform, lang: Lang) {
    let label = match p {
        Platform::Open => t(lang, "公开", "Open"),
        Platform::Local => t(lang, "本地", "Local"),
        _ => p.short(),
    };
    let col = match p {
        Platform::Kuwo => Color32::from_rgb(230, 145, 30),
        Platform::Local => Color32::from_rgb(92, 119, 200),
        Platform::QQ => Color32::from_rgb(38, 178, 106),
        Platform::Netease => Color32::from_rgb(224, 65, 65),
        Platform::Kugou => Color32::from_rgb(43, 137, 220),
        Platform::Migu => Color32::from_rgb(156, 99, 215),
        Platform::Open => Color32::from_rgb(20, 153, 144),
    };
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            col.r(),
            col.g(),
            col.b(),
            34,
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(10.0).strong().color(col));
        });
}

fn fmt_secs(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

#[test]
fn right_click_offers_download_and_waits_for_selection() {
    verify_download_menu(Platform::Netease);
}

#[test]
fn additional_catalogs_offer_source_selection_and_download() {
    verify_download_menu(Platform::Kugou);
    verify_download_menu(Platform::Migu);
}

#[test]
fn open_recording_can_be_downloaded_but_not_switched() {
    verify_download_menu(Platform::Open);
}

#[cfg(test)]
fn verify_download_menu(platform: Platform) {
    use egui::{Event, PointerButton, RawInput};
    let ctx = egui::Context::default();
    let mut app = MusicApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    let (tx, rx) = channel();
    app.download_tx = tx;
    app.nav = NavTab::Playlists;
    let songs = [Song {
        platform,
        id: "demo".into(),
        title: "Demo".into(),
        artist: "Artist".into(),
        album: String::new(),
        duration_secs: 30,
        kugou: None,
        cover_url: None,
    }];
    let mut frame = |pos: egui::Pos2, button: PointerButton, pressed: Option<bool>| {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(940., 600.))),
            ..Default::default()
        };
        input.events.push(Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            input.events.push(Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Default::default(),
            });
        }
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.render_song_table(ui, &songs, true, palette(false), false, ctx)
            });
        })
    };
    let pos = egui::pos2(154., 26.);
    for down in [None, Some(true), Some(false), None] {
        let _ = frame(pos, PointerButton::Secondary, down);
    }
    let out = frame(pos, PointerButton::Secondary, None);
    let mut point = None;
    let mut can_switch = false;
    let mut can_open_original = false;
    for shape in out.shapes {
        if let egui::Shape::Text(t) = shape.shape {
            can_switch |= t.galley.text().contains("切换音源");
            can_open_original |= t.galley.text().contains("在原平台打开");
            if t.galley.text().contains("下载歌曲") {
                point = Some(t.pos + t.galley.size() * 0.5);
            }
        }
    }
    assert!(rx.try_recv().is_err());
    assert_eq!(can_switch, platform != Platform::Open);
    assert_eq!(can_open_original, platform != Platform::Open);
    let menu = point.expect("download menu missing");
    for down in [None, Some(true), Some(false)] {
        let _ = frame(menu, PointerButton::Primary, down);
    }
    let (s, q, dir, _) = rx.try_recv().expect("download wasn't queued");
    assert_eq!(s, songs[0]);
    assert_eq!(q, Quality::Q320k);
    assert!(dir.is_absolute());
    assert!(rx.try_recv().is_err());
}

#[test]
fn automatic_check_respects_preferences_and_installation() {
    use crate::update::Status;
    let ctx = egui::Context::default();
    let mut app = MusicApp::new(&eframe::CreationContext::_new_kittest(ctx));
    app.tray = None;
    app.saved.settings.auto_update_check = false;
    app.update_status = Status::Checking;
    app.finish_auto_check(Status::Available("v2.0.0".into()));
    assert!(!app.update_notice);
    assert_eq!(app.update_status, Status::Idle);
    app.saved.settings.auto_update_check = true;
    app.update_status = Status::Checking;
    app.finish_auto_check(Status::Failed);
    assert_eq!(app.update_status, Status::Idle);
    assert!(
        app.next_update_check
            .duration_since(Instant::now())
            .as_secs()
            >= 3598
    );
    app.update_status = Status::Downloading(25);
    app.finish_auto_check(Status::Available("v2.0.0".into()));
    assert_eq!(app.update_status, Status::Downloading(25));
    app.update_status = Status::Checking;
    app.finish_auto_check(Status::Available("v2.0.0".into()));
    assert!(app.update_notice);
    assert_eq!(app.update_status, Status::Available("v2.0.0".into()));
}
