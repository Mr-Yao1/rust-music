use crate::i18n::t;
use crate::model::Lang;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemAction {
    ShowWindow,
    TogglePlay,
    Prev,
    Next,
    ToggleLyrics,
    VolUp,
    VolDown,
    Quit,
}

pub struct TrayController {
    _tray: TrayIcon,
    menu_rx: std::sync::mpsc::Receiver<MenuEvent>,
    id_show: String,
    id_play: String,
    id_prev: String,
    id_next: String,
    id_lyrics: String,
    id_quit: String,
    item_show: MenuItem,
    item_play: MenuItem,
    item_prev: MenuItem,
    item_next: MenuItem,
    item_lyrics: MenuItem,
    item_quit: MenuItem,
}

impl TrayController {
    #[cfg(windows)]
    pub fn notify_release(&self, tag: &str, lang: Lang) -> bool {
        use windows::{
            core::w,
            Win32::{
                Foundation::HWND,
                UI::{
                    Shell::*,
                    WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId},
                },
            },
        };
        // tray-icon 0.19 allocates its default public ID immediately before
        // the Shell ID. Only address the tray window owned by this process.
        let Some(id) = self
            ._tray
            .id()
            .0
            .parse::<u32>()
            .ok()
            .and_then(|v| v.checked_add(1))
        else {
            return false;
        };
        let mut hwnd = HWND::default();
        unsafe {
            loop {
                hwnd = FindWindowExW(None, hwnd, w!("tray_icon_app"), None);
                if hwnd.0 == 0 {
                    return false;
                }
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == std::process::id() {
                    break;
                }
            }
            let mut data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as _,
                hWnd: hwnd,
                uID: id,
                uFlags: NIF_INFO,
                dwInfoFlags: NIIF_INFO,
                ..Default::default()
            };
            let title = format!("Rust Music · {tag}");
            let body = t(
                lang,
                "发现新版本，打开 Rust Music → 设置 → 常规即可更新。",
                "An update is available. Open Rust Music → Settings → General.",
            );
            for (ch, v) in data.szInfoTitle[..63].iter_mut().zip(title.encode_utf16()) {
                *ch = v;
            }
            for (ch, v) in data.szInfo[..255].iter_mut().zip(body.encode_utf16()) {
                *ch = v;
            }
            Shell_NotifyIconW(NIM_MODIFY, &data).as_bool()
        }
    }

    pub fn new(lang: Lang, cc: &eframe::CreationContext<'_>) -> Option<Self> {
        let (dim, rgba) = build_r_icon_rgba(32);
        let icon = Icon::from_rgba(rgba, dim, dim).ok()?;
        let item_show = MenuItem::new(t(lang, "显示主窗口", "Show Window"), true, None);
        let item_play = MenuItem::new(t(lang, "播放 / 暂停", "Play / Pause"), true, None);
        let item_prev = MenuItem::new(t(lang, "上一首", "Previous"), true, None);
        let item_next = MenuItem::new(t(lang, "下一首", "Next"), true, None);
        let item_lyrics = MenuItem::new(t(lang, "桌面悬浮歌词", "Floating Lyrics"), true, None);
        let item_quit = MenuItem::new(t(lang, "退出", "Quit"), true, None);

        let menu = Menu::new();
        let _ = menu.append(&item_show);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_play);
        let _ = menu.append(&item_prev);
        let _ = menu.append(&item_next);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_lyrics);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Rust Music")
            .with_icon(icon)
            .with_menu_on_left_click(false)
            .build()
            .ok()?;

        let (tx, menu_rx) = std::sync::mpsc::channel();
        let quit = item_quit.id().clone();
        let ctx = cc.egui_ctx.clone();
        #[cfg(windows)]
        let hwnd = {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            cc.window_handle().ok().and_then(|w| match w.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                _ => None,
            })
        };
        MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
            let exiting = ev.id == quit;
            if tx.send(ev).is_err() {
                return;
            }
            // Hidden windows may not get a scheduled redraw. Queue the action first
            // so WM_CLOSE cannot be mistaken for a click on the title bar.
            #[cfg(windows)]
            if let Some(hwnd) = hwnd {
                #[link(name = "user32")]
                extern "system" {
                    fn PostMessageW(
                        hwnd: *mut std::ffi::c_void,
                        msg: u32,
                        w: usize,
                        l: isize,
                    ) -> i32;
                }
                unsafe {
                    let hwnd = hwnd as *mut std::ffi::c_void;
                    if exiting {
                        PostMessageW(hwnd, 0x0010, 0, 0);
                    } // WM_CLOSE
                    PostMessageW(hwnd, 0x000F, 0, 0); // WM_PAINT
                }
            }
            ctx.request_repaint();
        }));
        Some(Self {
            menu_rx,
            _tray: tray,
            id_show: item_show.id().0.clone(),
            id_play: item_play.id().0.clone(),
            id_prev: item_prev.id().0.clone(),
            id_next: item_next.id().0.clone(),
            id_lyrics: item_lyrics.id().0.clone(),
            id_quit: item_quit.id().0.clone(),
            item_show,
            item_play,
            item_prev,
            item_next,
            item_lyrics,
            item_quit,
        })
    }

    pub fn update_language(&self, lang: Lang) {
        self.item_show
            .set_text(t(lang, "显示主窗口", "Show Window"));
        self.item_play
            .set_text(t(lang, "播放 / 暂停", "Play / Pause"));
        self.item_prev.set_text(t(lang, "上一首", "Previous"));
        self.item_next.set_text(t(lang, "下一首", "Next"));
        self.item_lyrics
            .set_text(t(lang, "桌面悬浮歌词", "Floating Lyrics"));
        self.item_quit.set_text(t(lang, "退出", "Quit"));
    }

    pub fn poll(&self) -> Vec<SystemAction> {
        let mut out = Vec::new();
        while let Ok(ev) = self.menu_rx.try_recv() {
            let id = ev.id.0.as_str();
            if id == self.id_show {
                out.push(SystemAction::ShowWindow);
            } else if id == self.id_play {
                out.push(SystemAction::TogglePlay);
            } else if id == self.id_prev {
                out.push(SystemAction::Prev);
            } else if id == self.id_next {
                out.push(SystemAction::Next);
            } else if id == self.id_lyrics {
                out.push(SystemAction::ToggleLyrics);
            } else if id == self.id_quit {
                out.push(SystemAction::Quit);
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                out.push(SystemAction::ShowWindow);
            } else if let TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = ev
            {
                out.push(SystemAction::ShowWindow);
            }
        }
        out
    }
}

pub struct HotkeyController {
    manager: Option<GlobalHotKeyManager>,
    enabled: bool,
    registered: Vec<(u32, SystemAction)>,
    hotkeys: Vec<HotKey>,
}

impl HotkeyController {
    pub fn new(enabled: bool) -> Self {
        let mut ctrl = Self {
            manager: GlobalHotKeyManager::new().ok(),
            enabled: false,
            registered: Vec::new(),
            hotkeys: Vec::new(),
        };
        if enabled {
            ctrl.set_enabled(true);
        }
        ctrl
    }

    pub fn set_enabled(&mut self, enable: bool) {
        if self.enabled == enable {
            return;
        }
        let Some(mgr) = self.manager.as_ref() else {
            self.enabled = false;
            return;
        };
        if enable {
            let mods = Modifiers::CONTROL | Modifiers::ALT;
            let specs = [
                (Code::KeyP, SystemAction::TogglePlay),
                (Code::ArrowLeft, SystemAction::Prev),
                (Code::ArrowRight, SystemAction::Next),
                (Code::KeyL, SystemAction::ToggleLyrics),
                (Code::ArrowUp, SystemAction::VolUp),
                (Code::ArrowDown, SystemAction::VolDown),
            ];
            for (code, action) in specs {
                let hk = HotKey::new(Some(mods), code);
                if mgr.register(hk).is_ok() {
                    self.registered.push((hk.id(), action));
                    self.hotkeys.push(hk);
                }
            }
            self.enabled = true;
        } else {
            for hk in self.hotkeys.drain(..) {
                let _ = mgr.unregister(hk);
            }
            self.registered.clear();
            self.enabled = false;
        }
    }

    pub fn poll(&self) -> Vec<SystemAction> {
        let mut out = Vec::new();
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.state == HotKeyState::Pressed {
                if let Some((_, act)) = self.registered.iter().find(|(id, _)| *id == ev.id) {
                    out.push(*act);
                }
            }
        }
        out
    }

    pub fn active_count(&self) -> usize {
        self.registered.len()
    }
}

/// Use the same artwork as the embedded Windows icon, at native resolution.
pub fn build_r_icon_rgba(size: u32) -> (u32, Vec<u8>) {
    let png: &[u8] = match size {
        32 => include_bytes!("../assets/R-32.png"),
        64 => include_bytes!("../assets/R-64.png"),
        _ => include_bytes!("../assets/R-256.png"),
    };
    let image = image::load_from_memory(png)
        .expect("embedded R logo")
        .into_rgba8();
    (image.width(), image.into_raw())
}
#[test]
fn icon_sizes() {
    for n in [32, 64, 256] {
        let (dim, rgba) = build_r_icon_rgba(n);
        assert_eq!(dim, n);
        assert_eq!(rgba.len(), (n * n * 4) as usize);
        assert_eq!(rgba[3], 0);
        assert_eq!(rgba[((n * n / 2 + n / 2) * 4 + 3) as usize], 255);
    }
}
