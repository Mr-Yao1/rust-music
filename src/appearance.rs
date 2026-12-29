use eframe::egui::{self, Color32, TextureHandle};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub system: bool,
    pub background: usize,
    pub tint: u8,
    pub accent: usize,
    pub font: String,
    pub smooth: bool,
    pub speed: usize,
    pub marquee: bool,
    pub spin_cover: bool,
}
impl Default for Appearance {
    fn default() -> Self {
        Self {
            system: false,
            background: 1,
            tint: 56,
            accent: 0,
            font: String::new(),
            smooth: false,
            speed: 1,
            marquee: true,
            spin_cover: true,
        }
    }
}
impl Appearance {
    pub fn duration(&self) -> f32 {
        [0.36, 0.23, 0.13][self.speed.min(2)]
    }
}
#[link(name = "user32")]
extern "system" {
    fn SystemParametersInfoW(action: u32, len: u32, out: *mut u16, flags: u32) -> i32;
    fn SetWindowCompositionAttribute(hwnd: isize, info: *mut Attr) -> i32;
}
#[link(name = "dwmapi")]
extern "system" {
    fn DwmGetColorizationColor(color: *mut u32, opaque: *mut i32) -> i32;
}
#[repr(C)]
struct Attr {
    key: u32,
    data: *mut c_void,
    len: usize,
}
fn blur(frame: &eframe::Frame, on: bool) -> bool {
    let Some(RawWindowHandle::Win32(h)) = frame.window_handle().ok().map(|w| w.as_raw()) else {
        return false;
    };
    let mut policy = [if on { 3u32 } else { 0 }, 0, 0, 0];
    let mut attr = Attr {
        key: 19,
        data: policy.as_mut_ptr().cast(),
        len: std::mem::size_of_val(&policy),
    };
    unsafe { SetWindowCompositionAttribute(h.hwnd.get(), &mut attr) != 0 }
}
fn wallpaper() -> Option<(egui::ColorImage, Color32)> {
    let mut path = [0u16; 1024];
    unsafe {
        SystemParametersInfoW(0x73, path.len() as u32, path.as_mut_ptr(), 0);
    }
    let path = String::from_utf16_lossy(&path[..path.iter().position(|v| *v == 0)?]);
    let image = std::fs::read(path)
        .ok()
        .and_then(|v| image::load_from_memory(&v).ok())
        .or_else(|| {
            let p = std::path::PathBuf::from(std::env::var_os("APPDATA")?)
                .join(r"Microsoft\Windows\Themes\TranscodedWallpaper");
            image::load_from_memory(&std::fs::read(p).ok()?).ok()
        })?
        .thumbnail(180, 120)
        .to_rgb8();
    let mut sum = [0f32; 3];
    let mut weight = 0.;
    for px in image.pixels() {
        let [r, g, b] = px.0;
        let w = (r.max(g).max(b) - r.min(g).min(b)) as f32;
        for i in 0..3 {
            sum[i] += px[i] as f32 * w;
        }
        weight += w;
    }
    let mut color = Color32::from_rgb(88, 114, 190);
    if weight > image.len() as f32 * 3. {
        let avg = sum.map(|v| v / weight);
        let lo = avg.into_iter().fold(255., f32::min);
        let hi = avg.into_iter().fold(0., f32::max);
        if hi - lo > 12. {
            let [r, g, b] = avg.map(|v| (70. + (v - lo) * 114. / (hi - lo)) as u8);
            color = Color32::from_rgb(r, g, b);
        }
    }
    let image = image::imageops::blur(&image, 16.);
    Some((
        egui::ColorImage::from_rgb([image.width() as usize, image.height() as usize], &image),
        color,
    ))
}
pub struct Surface {
    pub image: Option<TextureHandle>,
    pub colors: [Color32; 10],
    pub live: bool,
    pub loading: bool,
    pending: std::sync::mpsc::Receiver<Option<(egui::ColorImage, Color32)>>,
    last: Option<bool>,
}
impl Surface {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, pending) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(wallpaper());
            ctx.request_repaint();
        });
        let mut win = 0xff168ae0;
        let mut opaque = 0;
        unsafe {
            DwmGetColorizationColor(&mut win, &mut opaque);
        }
        let [_, r, g, b] = win.to_be_bytes();
        Self {
            colors: [
                [89, 115, 191],
                [r, g, b],
                [88, 127, 221],
                [141, 100, 222],
                [207, 77, 156],
                [218, 74, 91],
                [215, 108, 28],
                [199, 145, 12],
                [31, 166, 91],
                [16, 155, 147],
            ]
            .map(|[r, g, b]| Color32::from_rgb(r, g, b)),
            image: None,
            pending,
            last: None,
            live: false,
            loading: true,
        }
    }
    pub fn update(&mut self, ctx: &egui::Context, frame: &eframe::Frame, mode: usize) {
        if self.loading {
            match self.pending.try_recv() {
                Ok(data) => {
                    self.loading = false;
                    if let Some((img, c)) = data {
                        self.colors[0] = c;
                        self.image =
                            Some(ctx.load_texture("wallpaper", img, egui::TextureOptions::LINEAR));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.loading = false,
                _ => {}
            }
        }
        let live = mode == 0;
        if self.last != Some(live) {
            self.live = blur(frame, live) && live;
            self.last = Some(live);
        }
    }
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(dc: *mut c_void) -> *mut c_void;
    fn DeleteDC(dc: *mut c_void) -> i32;
    fn CreateFontW(
        height: i32,
        width: i32,
        esc: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out: u32,
        clip: u32,
        quality: u32,
        pitch: u32,
        name: *const u16,
    ) -> *mut c_void;
    fn SelectObject(dc: *mut c_void, obj: *mut c_void) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> i32;
    fn GetTextFaceW(dc: *mut c_void, count: i32, buf: *mut u16) -> i32;
    fn GetFontData(dc: *mut c_void, table: u32, offset: u32, data: *mut u8, len: u32) -> u32;
}
pub fn font(name: &str) -> Option<Vec<u8>> {
    let face: Vec<u16> = name.encode_utf16().chain([0]).collect();
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let f = CreateFontW(-16, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, face.as_ptr());
        let old = SelectObject(dc, f);
        let mut buf = [0u16; 64];
        GetTextFaceW(dc, 64, buf.as_mut_ptr());
        let actual = String::from_utf16_lossy(&buf)
            .trim_end_matches('\0')
            .to_lowercase();
        let bytes = (|| {
            if actual != name.to_lowercase() {
                return None;
            }
            let len = GetFontData(dc, 0, 0, std::ptr::null_mut(), 0);
            if !(100..=64000000).contains(&len) {
                return None;
            }
            let mut v = vec![0; len as usize];
            if GetFontData(dc, 0, 0, v.as_mut_ptr(), len) != len {
                return None;
            }
            ab_glyph::FontRef::try_from_slice(&v).ok()?;
            Some(v)
        })();
        SelectObject(dc, old);
        DeleteObject(f);
        DeleteDC(dc);
        bytes
    }
}

#[link(name = "advapi32")]
extern "system" {
    fn RegGetValueW(
        key: isize,
        path: *const u16,
        name: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut u8,
        size: *mut u32,
    ) -> i32;
    fn RegSetKeyValueW(
        key: isize,
        path: *const u16,
        name: *const u16,
        kind: u32,
        data: *const u8,
        size: u32,
    ) -> i32;
    fn RegDeleteKeyValueW(key: isize, path: *const u16, name: *const u16) -> i32;
}
const USER: isize = 0x80000001u32 as i32 as isize;
fn run_key() -> (Vec<u16>, Vec<u16>) {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect();
    (
        wide(r"Software\Microsoft\Windows\CurrentVersion\Run"),
        wide("Rust Music"),
    )
}
pub fn startup_enabled() -> bool {
    let (path, name) = run_key();
    let mut len = 0;
    unsafe {
        RegGetValueW(
            USER,
            path.as_ptr(),
            name.as_ptr(),
            2,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut len,
        ) == 0
            && len > 2
    }
}
pub fn set_startup(on: bool) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let (path, name) = run_key();
    let code = if on {
        let exe = std::env::current_exe()?;
        let command: Vec<u16> = std::iter::once(34)
            .chain(exe.as_os_str().encode_wide())
            .chain([34, 0])
            .collect();
        unsafe {
            RegSetKeyValueW(
                USER,
                path.as_ptr(),
                name.as_ptr(),
                1,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(USER, path.as_ptr(), name.as_ptr()) }
    };
    if code == 0 || (!on && code == 2) {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(code))
    }
}
