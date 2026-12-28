//! Pure Win32 GDI+ layered floating lyrics window (true per-pixel alpha).
//! Zero OpenGL viewport overhead, native Windows multilingual font fallback
//! (Chinese, English, Japanese, Korean, Spanish, Portuguese, symbols).

#[derive(Clone, Debug, PartialEq)]
pub struct LyricsState {
    pub visible: bool,
    pub locked: bool,
    pub font_size: f32,
    pub color: [u8; 3],
    pub sub_color: [u8; 3],
    pub sub_size: f32,
    pub playing: bool,
    pub translate: bool,
    pub current: String,
    pub next: String,
    pub zh: bool,
}

impl Default for LyricsState {
    fn default() -> Self {
        Self {
            visible: false,
            locked: false,
            font_size: 26.,
            color: [255; 3],
            sub_color: [255; 3],
            sub_size: 18.,
            playing: false,
            translate: true,
            current: String::new(),
            next: String::new(),
            zh: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum LyricsEvent {
    Close,
    ToggleLock,
    SizeDelta(f32),
    Prev,
    Play,
    Next,
    Translate,
    Color,
    SubColor,
    SubSize(f32),
}

#[cfg(target_os = "windows")]
mod imp {
    use super::{LyricsEvent, LyricsState};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread;

    type Hwnd = *mut c_void;
    type Hdc = *mut c_void;
    type Hbitmap = *mut c_void;
    type Hgdiobj = *mut c_void;
    type Hinstance = *mut c_void;
    type Hcursor = *mut c_void;
    type GpPtr = *mut c_void;

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

    const SW_HIDE: i32 = 0;
    const SW_SHOWNOACTIVATE: i32 = 4;

    const WM_DESTROY: u32 = 0x0002;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_MOUSELEAVE: u32 = 0x02A3;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_APP_UPDATE: u32 = 0x8001;
    const WM_QUIT_THREAD: u32 = 0x8002;

    const HTCAPTION: isize = 2;
    const HTCLIENT: isize = 1;
    const TME_LEAVE: u32 = 0x0000_0002;
    const ULW_ALPHA: u32 = 0x0000_0002;
    const AC_SRC_OVER: u8 = 0;
    const AC_SRC_ALPHA: u8 = 1;
    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;

    const IDC_ARROW: usize = 32512;
    const PM_REMOVE: u32 = 0x0001;
    const GWLP_USERDATA: i32 = -21;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;

    // GDI+ constants
    const SMOOTHING_MODE_ANTI_ALIAS: i32 = 4;
    const TEXT_HINT_ANTI_ALIAS: i32 = 4;
    const UNIT_PIXEL: i32 = 2;
    const FONT_STYLE_REGULAR: i32 = 0;
    const FONT_STYLE_BOLD: i32 = 1;
    const STRING_ALIGN_CENTER: i32 = 1;
    const STRING_FLAG_NO_WRAP: i32 = 0x0000_1000;
    const STRING_TRIM_ELLIPSIS: i32 = 3;

    const WIN_W: i32 = 860;
    const WIN_H: i32 = 174;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Size {
        cx: i32,
        cy: i32,
    }

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct RectF {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    }

    #[repr(C)]
    struct BlendFunction {
        blend_op: u8,
        blend_flags: u8,
        source_constant_alpha: u8,
        alpha_format: u8,
    }

    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        bmi_header: BitmapInfoHeader,
        bmi_colors: [u32; 1],
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: extern "system" fn(Hwnd, u32, usize, isize) -> isize,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: Hinstance,
        h_icon: Hinstance,
        h_cursor: Hcursor,
        hbr_background: Hgdiobj,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: Hinstance,
    }

    #[repr(C)]
    struct TrackMouseEvent {
        cb_size: u32,
        dw_flags: u32,
        hwnd_track: Hwnd,
        dw_hover_time: u32,
    }

    #[repr(C)]
    struct GdiplusStartupInput {
        gdiplus_version: u32,
        debug_event_callback: *const c_void,
        suppress_background_thread: i32,
        suppress_external_codecs: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> Hinstance;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: Hwnd,
            menu: Hwnd,
            instance: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetMessagePos() -> u32;
        fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostQuitMessage(code: i32);
        fn LoadCursorW(inst: Hinstance, name: usize) -> Hcursor;
        fn GetSystemMetrics(idx: i32) -> i32;
        fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn GetDC(hwnd: Hwnd) -> Hdc;
        fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
        fn UpdateLayeredWindow(
            hwnd: Hwnd,
            hdc_dst: Hdc,
            pt_dst: *const Point,
            psize: *const Size,
            hdc_src: Hdc,
            pt_src: *const Point,
            cr_key: u32,
            pblend: *const BlendFunction,
            flags: u32,
        ) -> i32;

        fn TrackMouseEvent(tme: *mut TrackMouseEvent) -> i32;
        fn SetWindowLongPtrW(hwnd: Hwnd, idx: i32, val: isize) -> isize;
        fn GetWindowLongPtrW(hwnd: Hwnd, idx: i32) -> isize;
        fn PeekMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
        fn DeleteDC(hdc: Hdc) -> i32;
        fn CreateDIBSection(
            hdc: Hdc,
            pbmi: *const BitmapInfo,
            usage: u32,
            ppv_bits: *mut *mut c_void,
            h_section: *mut c_void,
            offset: u32,
        ) -> Hbitmap;
        fn SelectObject(hdc: Hdc, h: Hgdiobj) -> Hgdiobj;
        fn DeleteObject(h: Hgdiobj) -> i32;
    }

    #[link(name = "gdiplus")]
    extern "system" {
        fn GdiplusStartup(
            token: *mut usize,
            input: *const GdiplusStartupInput,
            output: *mut c_void,
        ) -> i32;
        fn GdiplusShutdown(token: usize);
        fn GdipCreateBitmapFromScan0(
            width: i32,
            height: i32,
            stride: i32,
            format: i32,
            data: *mut c_void,
            bitmap: *mut GpPtr,
        ) -> i32;
        fn GdipGetImageGraphicsContext(image: GpPtr, graphics: *mut GpPtr) -> i32;
        fn GdipDisposeImage(image: GpPtr) -> i32;
        fn GdipDeleteGraphics(graphics: GpPtr) -> i32;
        fn GdipSetSmoothingMode(graphics: GpPtr, mode: i32) -> i32;
        fn GdipSetTextRenderingHint(graphics: GpPtr, hint: i32) -> i32;
        fn GdipGraphicsClear(graphics: GpPtr, color: u32) -> i32;
        fn GdipCreateSolidFill(color: u32, brush: *mut GpPtr) -> i32;
        fn GdipDeleteBrush(brush: GpPtr) -> i32;
        fn GdipCreatePen1(color: u32, width: f32, unit: i32, pen: *mut GpPtr) -> i32;
        fn GdipDeletePen(pen: GpPtr) -> i32;
        fn GdipCreatePath(fill_mode: i32, path: *mut GpPtr) -> i32;
        fn GdipDeletePath(path: GpPtr) -> i32;
        fn GdipAddPathArc(
            path: GpPtr,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            start: f32,
            sweep: f32,
        ) -> i32;
        fn GdipClosePathFigure(path: GpPtr) -> i32;
        fn GdipFillPath(graphics: GpPtr, brush: GpPtr, path: GpPtr) -> i32;
        fn GdipDrawPath(graphics: GpPtr, pen: GpPtr, path: GpPtr) -> i32;
        fn GdipCreateFontFamilyFromName(
            name: *const u16,
            collection: GpPtr,
            family: *mut GpPtr,
        ) -> i32;
        fn GdipDeleteFontFamily(family: GpPtr) -> i32;
        fn GdipCreateFont(
            family: GpPtr,
            em_size: f32,
            style: i32,
            unit: i32,
            font: *mut GpPtr,
        ) -> i32;
        fn GdipDeleteFont(font: GpPtr) -> i32;
        fn GdipCreateStringFormat(flags: i32, lang: u16, format: *mut GpPtr) -> i32;
        fn GdipDeleteStringFormat(format: GpPtr) -> i32;
        fn GdipSetStringFormatAlign(format: GpPtr, align: i32) -> i32;
        fn GdipSetStringFormatLineAlign(format: GpPtr, align: i32) -> i32;
        fn GdipSetStringFormatTrimming(format: GpPtr, trimming: i32) -> i32;
        fn GdipDrawString(
            graphics: GpPtr,
            text: *const u16,
            length: i32,
            font: GpPtr,
            layout_rect: *const RectF,
            format: GpPtr,
            brush: GpPtr,
        ) -> i32;
    }

    struct WinContext {
        state: Arc<Mutex<LyricsState>>,
        ev_tx: Sender<LyricsEvent>,
        hovered: bool,
        tracking: bool,
    }

    // Hover pill geometry (centered near top of WIN_W x WIN_H)

    const PILL_W: f32 = 774.;
    const PILL_H: f32 = 36.;
    const PILL_X: f32 = (WIN_W as f32 - PILL_W) * 0.5;
    const PILL_Y: f32 = 4.;
    fn button_rects() -> [(LyricsEvent, f32, f32, f32, f32); 12] {
        use LyricsEvent::*;
        let mut x = PILL_X + 90.;
        [
            Prev,
            Play,
            Next,
            SizeDelta(-2.),
            SizeDelta(2.),
            Color,
            Translate,
            SubSize(-2.),
            SubSize(2.),
            SubColor,
            ToggleLock,
            Close,
        ]
        .map(|ev| {
            let w = match ev {
                Prev | Next | SubColor | Translate | Color | ToggleLock => 62.,
                Close => 30.,
                _ => 46.,
            };
            let rect = (ev, x, PILL_Y + 4., w, 28.);
            x += w + 5.;
            rect
        })
    }
    fn rgb([r, g, b]: [u8; 3]) -> u32 {
        u32::from_be_bytes([255, r, g, b])
    }
    fn hit_button(x: i32, y: i32) -> Option<LyricsEvent> {
        let (fx, fy) = (x as f32, y as f32);
        for (ev, bx, by, bw, bh) in button_rects() {
            if fx >= bx && fx <= bx + bw && fy >= by && fy <= by + bh {
                return Some(ev);
            }
        }
        None
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn add_rounded_rect(path: GpPtr, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let d = r * 2.0;
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    }

    unsafe fn paint_layered(hwnd: Hwnd, st: &LyricsState, hovered: bool) {
        let screen_dc = GetDC(null_mut());
        let mem_dc = CreateCompatibleDC(screen_dc);

        let bmi = BitmapInfo {
            bmi_header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: WIN_W,
                bi_height: -WIN_H, // top-down DIB
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: BI_RGB,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            bmi_colors: [0],
        };

        let mut bits: *mut c_void = null_mut();
        let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if hbmp.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(null_mut(), screen_dc);
            return;
        }
        let old_bmp = SelectObject(mem_dc, hbmp);

        let mut gfx: GpPtr = null_mut();
        // UpdateLayeredWindow needs premultiplied BGRA in the DIB.
        let mut bitmap = null_mut();
        const PARGB32: i32 = 0x000E200B;
        if GdipCreateBitmapFromScan0(WIN_W, WIN_H, WIN_W * 4, PARGB32, bits, &mut bitmap) == 0
            && GdipGetImageGraphicsContext(bitmap, &mut gfx) == 0
            && !gfx.is_null()
        {
            GdipSetSmoothingMode(gfx, SMOOTHING_MODE_ANTI_ALIAS);
            GdipSetTextRenderingHint(gfx, TEXT_HINT_ANTI_ALIAS);
            GdipGraphicsClear(gfx, 0x0000_0000); // True 0% alpha transparent!

            let mut family: GpPtr = null_mut();
            let fam_name = to_wide("Microsoft YaHei");
            if GdipCreateFontFamilyFromName(fam_name.as_ptr(), null_mut(), &mut family) != 0 {
                let fallback = to_wide("Segoe UI");
                GdipCreateFontFamilyFromName(fallback.as_ptr(), null_mut(), &mut family);
            }

            let mut fmt_center: GpPtr = null_mut();
            GdipCreateStringFormat(STRING_FLAG_NO_WRAP, 0, &mut fmt_center);
            GdipSetStringFormatAlign(fmt_center, STRING_ALIGN_CENTER);
            GdipSetStringFormatLineAlign(fmt_center, STRING_ALIGN_CENTER);
            GdipSetStringFormatTrimming(fmt_center, STRING_TRIM_ELLIPSIS);

            // Hover pill toolbar (silky semi-transparent dark capsule)
            if hovered {
                let mut bridge = null_mut();
                GdipCreatePath(0, &mut bridge);
                add_rounded_rect(bridge, 4., 3., 852., 166., 20.);
                let mut shade = null_mut();
                GdipCreateSolidFill(0x5109101D, &mut shade);
                GdipFillPath(gfx, shade, bridge);
                GdipDeleteBrush(shade);
                GdipDeletePath(bridge);
                let mut pill_path: GpPtr = null_mut();
                GdipCreatePath(0, &mut pill_path);
                add_rounded_rect(pill_path, PILL_X, PILL_Y, PILL_W, PILL_H, 13.0);
                let mut bg_brush: GpPtr = null_mut();
                GdipCreateSolidFill(0xC814_1A26, &mut bg_brush);
                let mut border_pen: GpPtr = null_mut();
                GdipCreatePen1(0x45FF_FFFF, 1.0, UNIT_PIXEL, &mut border_pen);
                GdipFillPath(gfx, bg_brush, pill_path);
                GdipDrawPath(gfx, border_pen, pill_path);
                GdipDeleteBrush(bg_brush);
                GdipDeletePen(border_pen);
                GdipDeletePath(pill_path);

                let mut small_font: GpPtr = null_mut();
                GdipCreateFont(
                    family,
                    11.5,
                    FONT_STYLE_REGULAR,
                    UNIT_PIXEL,
                    &mut small_font,
                );
                let mut lbl_brush: GpPtr = null_mut();
                GdipCreateSolidFill(0xE8E6_EDF8, &mut lbl_brush);

                let drag_lbl = match (st.zh, st.locked) {
                    (true, true) => "已锁定",
                    (true, false) => "拖动歌词",
                    (false, true) => "Locked",
                    (false, false) => "Drag",
                };
                let drag_w = to_wide(drag_lbl);
                let drag_rc = RectF {
                    x: PILL_X + 10.0,
                    y: PILL_Y,
                    w: 110.0,
                    h: PILL_H,
                };
                let mut fmt_left: GpPtr = null_mut();
                GdipCreateStringFormat(STRING_FLAG_NO_WRAP, 0, &mut fmt_left);
                GdipSetStringFormatLineAlign(fmt_left, STRING_ALIGN_CENTER);
                GdipDrawString(
                    gfx,
                    drag_w.as_ptr(),
                    -1,
                    small_font,
                    &drag_rc,
                    fmt_left,
                    lbl_brush,
                );
                GdipDeleteStringFormat(fmt_left);

                let mut btn_brush: GpPtr = null_mut();
                GdipCreateSolidFill(0x38FF_FFFF, &mut btn_brush);

                let btn_labels = if st.zh {
                    [
                        "上一首",
                        if st.playing { "暂停" } else { "播放" },
                        "下一首",
                        "A−",
                        "A+",
                        "原文色",
                        if st.translate {
                            "译文开"
                        } else {
                            "译文关"
                        },
                        "译−",
                        "译+",
                        "译文色",
                        if st.locked { "解锁" } else { "锁定" },
                        "×",
                    ]
                } else {
                    [
                        "Prev",
                        if st.playing { "Pause" } else { "Play" },
                        "Next",
                        "A−",
                        "A+",
                        "Color",
                        if st.translate { "Sub on" } else { "Sub off" },
                        "T−",
                        "T+",
                        "T color",
                        if st.locked { "Unlock" } else { "Lock" },
                        "×",
                    ]
                };
                for ((_, bx, by, bw, bh), lbl) in button_rects().iter().zip(btn_labels.iter()) {
                    let mut bp: GpPtr = null_mut();
                    GdipCreatePath(0, &mut bp);
                    add_rounded_rect(bp, *bx, *by, *bw, *bh, 7.0);
                    GdipFillPath(gfx, btn_brush, bp);
                    GdipDeletePath(bp);
                    let lw = to_wide(lbl);
                    let rc = RectF {
                        x: *bx,
                        y: *by,
                        w: *bw,
                        h: *bh,
                    };
                    let mut bf: GpPtr = null_mut();
                    let sz = 12.;
                    GdipCreateFont(family, sz, FONT_STYLE_REGULAR, UNIT_PIXEL, &mut bf);
                    GdipDrawString(gfx, lw.as_ptr(), -1, bf, &rc, fmt_center, lbl_brush);
                    GdipDeleteFont(bf);
                }
                GdipDeleteBrush(btn_brush);
                GdipDeleteBrush(lbl_brush);
                GdipDeleteFont(small_font);
            }

            // Main floating lyric line + soft multi-pass drop shadow (true alpha!)
            let fs = st.font_size.clamp(16.0, 44.0);
            let mut main_font: GpPtr = null_mut();
            GdipCreateFont(family, fs, FONT_STYLE_BOLD, UNIT_PIXEL, &mut main_font);
            let mut shadow_brush: GpPtr = null_mut();
            GdipCreateSolidFill(0xA80B_1018, &mut shadow_brush);
            let mut main_brush: GpPtr = null_mut();
            GdipCreateSolidFill(rgb(st.color), &mut main_brush);

            let has_next = !st.next.is_empty();
            let main_y = if has_next { 44.0 } else { 58.0 };
            let cur_w = to_wide(&st.current);
            for (ox, oy) in [
                (-1.5_f32, 0.0_f32),
                (1.5, 0.0),
                (0.0, 1.8),
                (0.0, -1.2),
                (-1.2, 1.5),
                (1.2, 1.5),
            ] {
                let rc = RectF {
                    x: 16.0 + ox,
                    y: main_y + oy,
                    w: (WIN_W - 32) as f32,
                    h: fs + 18.0,
                };
                GdipDrawString(
                    gfx,
                    cur_w.as_ptr(),
                    -1,
                    main_font,
                    &rc,
                    fmt_center,
                    shadow_brush,
                );
            }
            let main_rc = RectF {
                x: 16.0,
                y: main_y,
                w: (WIN_W - 32) as f32,
                h: fs + 18.0,
            };
            GdipDrawString(
                gfx,
                cur_w.as_ptr(),
                -1,
                main_font,
                &main_rc,
                fmt_center,
                main_brush,
            );

            // Optional next line preview
            if has_next {
                let sub_fs = st.sub_size.clamp(12., 36.);
                let mut sub_font: GpPtr = null_mut();
                GdipCreateFont(
                    family,
                    sub_fs,
                    FONT_STYLE_REGULAR,
                    UNIT_PIXEL,
                    &mut sub_font,
                );
                let mut sub_brush: GpPtr = null_mut();
                GdipCreateSolidFill(rgb(st.sub_color), &mut sub_brush);
                let mut sub_shadow: GpPtr = null_mut();
                GdipCreateSolidFill(0x900B_1018, &mut sub_shadow);

                let next_w = to_wide(&st.next);
                let sub_y = main_y + fs + 16.;
                for (ox, oy) in [(-1.0_f32, 1.0_f32), (1.0, 1.0), (0.0, 1.4)] {
                    let rc = RectF {
                        x: 20.0 + ox,
                        y: sub_y + oy,
                        w: (WIN_W - 40) as f32,
                        h: sub_fs + 14.0,
                    };
                    GdipDrawString(
                        gfx,
                        next_w.as_ptr(),
                        -1,
                        sub_font,
                        &rc,
                        fmt_center,
                        sub_shadow,
                    );
                }
                let sub_rc = RectF {
                    x: 20.0,
                    y: sub_y,
                    w: (WIN_W - 40) as f32,
                    h: sub_fs + 14.0,
                };
                GdipDrawString(
                    gfx,
                    next_w.as_ptr(),
                    -1,
                    sub_font,
                    &sub_rc,
                    fmt_center,
                    sub_brush,
                );
                GdipDeleteBrush(sub_brush);
                GdipDeleteBrush(sub_shadow);
                GdipDeleteFont(sub_font);
            }

            GdipDeleteBrush(shadow_brush);
            GdipDeleteBrush(main_brush);
            GdipDeleteFont(main_font);
            GdipDeleteStringFormat(fmt_center);
            if !family.is_null() {
                GdipDeleteFontFamily(family);
            }
            GdipDeleteGraphics(gfx);
        }

        if !bitmap.is_null() {
            GdipDisposeImage(bitmap);
        }
        let mut win_rc = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        GetWindowRect(hwnd, &mut win_rc);
        let pt_dst = Point {
            x: win_rc.left,
            y: win_rc.top,
        };
        let sz = Size {
            cx: WIN_W,
            cy: WIN_H,
        };
        let pt_src = Point { x: 0, y: 0 };
        let blend = BlendFunction {
            blend_op: AC_SRC_OVER,
            blend_flags: 0,
            source_constant_alpha: 255,
            alpha_format: AC_SRC_ALPHA,
        };
        UpdateLayeredWindow(
            hwnd, screen_dc, &pt_dst, &sz, mem_dc, &pt_src, 0, &blend, ULW_ALPHA,
        );

        SelectObject(mem_dc, old_bmp);
        DeleteObject(hbmp);
        DeleteDC(mem_dc);
        ReleaseDC(null_mut(), screen_dc);
    }

    extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize {
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinContext;
            if ptr.is_null() {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let ctx = &mut *ptr;

            match msg {
                WM_NCHITTEST => HTCLIENT,
                WM_LBUTTONDOWN => {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    if let Some(ev) = hit_button(x, y).filter(|_| ctx.hovered) {
                        let _ = ctx.ev_tx.send(ev);
                        return 0;
                    }
                    if !ctx.state.lock().map(|s| s.locked).unwrap_or(true) {
                        PostMessageW(hwnd, 0x00A1, HTCAPTION as usize, GetMessagePos() as isize);
                    }
                    0
                }
                WM_MOUSEMOVE => {
                    if !ctx.tracking {
                        let mut tme = TrackMouseEvent {
                            cb_size: std::mem::size_of::<TrackMouseEvent>() as u32,
                            dw_flags: TME_LEAVE,
                            hwnd_track: hwnd,
                            dw_hover_time: 0,
                        };
                        TrackMouseEvent(&mut tme);
                        ctx.tracking = true;
                    }
                    if !ctx.hovered {
                        ctx.hovered = true;
                        if let Ok(st) = ctx.state.lock() {
                            paint_layered(hwnd, &st, true);
                        }
                    }
                    0
                }
                WM_MOUSELEAVE => {
                    ctx.hovered = false;
                    ctx.tracking = false;
                    if let Ok(st) = ctx.state.lock() {
                        paint_layered(hwnd, &st, false);
                    }
                    0
                }
                WM_APP_UPDATE => {
                    if let Ok(st) = ctx.state.lock() {
                        if st.visible {
                            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            paint_layered(hwnd, &st, ctx.hovered);
                        } else {
                            ShowWindow(hwnd, SW_HIDE);
                        }
                    }
                    0
                }
                WM_QUIT_THREAD => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    pub struct NativeLyricsWindow {
        state: Arc<Mutex<LyricsState>>,
        last: LyricsState,
        hwnd: Arc<Mutex<Option<usize>>>,
        ev_rx: Receiver<LyricsEvent>,
    }

    impl NativeLyricsWindow {
        pub fn new() -> Self {
            let state = Arc::new(Mutex::new(LyricsState::default()));
            let state_bg = Arc::clone(&state);
            let hwnd_slot = Arc::new(Mutex::new(None::<usize>));
            let hwnd_bg = Arc::clone(&hwnd_slot);
            let (ev_tx, ev_rx) = channel();

            thread::Builder::new()
                .name("native-lyrics".to_string())
                .spawn(move || unsafe {
                    let mut gdip_token: usize = 0;
                    let startup = GdiplusStartupInput {
                        gdiplus_version: 1,
                        debug_event_callback: null(),
                        suppress_background_thread: 0,
                        suppress_external_codecs: 0,
                    };
                    if GdiplusStartup(&mut gdip_token, &startup, null_mut()) != 0 {
                        return;
                    }

                    let hinst = GetModuleHandleW(null());
                    let cls = to_wide("RustMusicNativeLyrics");
                    let wc = WndClassExW {
                        cb_size: std::mem::size_of::<WndClassExW>() as u32,
                        style: 0,
                        lpfn_wnd_proc: wnd_proc,
                        cb_cls_extra: 0,
                        cb_wnd_extra: 0,
                        h_instance: hinst,
                        h_icon: null_mut(),
                        h_cursor: LoadCursorW(null_mut(), IDC_ARROW),
                        hbr_background: null_mut(),
                        lpsz_menu_name: null(),
                        lpsz_class_name: cls.as_ptr(),
                        h_icon_sm: null_mut(),
                    };
                    RegisterClassExW(&wc);

                    let sw = GetSystemMetrics(SM_CXSCREEN);
                    let sh = GetSystemMetrics(SM_CYSCREEN);
                    let x = ((sw - WIN_W) / 2).max(0);
                    let y = (sh - WIN_H - 96).max(40);
                    let title = to_wide("Rust Music Lyrics");
                    let hwnd = CreateWindowExW(
                        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                        cls.as_ptr(),
                        title.as_ptr(),
                        WS_POPUP,
                        x,
                        y,
                        WIN_W,
                        WIN_H,
                        null_mut(),
                        null_mut(),
                        hinst,
                        null_mut(),
                    );
                    if hwnd.is_null() {
                        GdiplusShutdown(gdip_token);
                        return;
                    }

                    let ctx_box = Box::new(WinContext {
                        state: Arc::clone(&state_bg),
                        ev_tx,
                        hovered: false,
                        tracking: false,
                    });
                    let raw_ctx = Box::into_raw(ctx_box);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ctx as isize);

                    if let Ok(mut slot) = hwnd_bg.lock() {
                        *slot = Some(hwnd as usize);
                    }

                    // Initial sync in case state was already updated before window finished creating
                    if let Ok(st) = state_bg.lock() {
                        if st.visible {
                            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            paint_layered(hwnd, &st, false);
                        }
                    }

                    let mut msg = Msg {
                        hwnd: null_mut(),
                        message: 0,
                        wparam: 0,
                        lparam: 0,
                        time: 0,
                        pt: Point { x: 0, y: 0 },
                    };
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    // Drain any queued messages cleanly
                    while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {}

                    if !raw_ctx.is_null() {
                        drop(Box::from_raw(raw_ctx));
                    }
                    GdiplusShutdown(gdip_token);
                })
                .expect("spawn native lyrics thread");

            Self {
                state,
                last: LyricsState::default(),
                hwnd: hwnd_slot,
                ev_rx,
            }
        }

        pub fn update(&mut self, next: LyricsState) {
            if next == self.last {
                return;
            }
            self.last = next.clone();
            if let Ok(mut st) = self.state.lock() {
                *st = next;
            }
            if let Ok(slot) = self.hwnd.lock() {
                if let Some(h) = *slot {
                    unsafe {
                        PostMessageW(h as Hwnd, WM_APP_UPDATE, 0, 0);
                    }
                }
            }
        }

        pub fn poll_events(&self) -> Vec<LyricsEvent> {
            let mut out = Vec::new();
            while let Ok(ev) = self.ev_rx.try_recv() {
                out.push(ev);
            }
            out
        }
    }

    impl Drop for NativeLyricsWindow {
        fn drop(&mut self) {
            if let Ok(slot) = self.hwnd.lock() {
                if let Some(h) = *slot {
                    unsafe {
                        PostMessageW(h as Hwnd, WM_QUIT_THREAD, 0, 0);
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::NativeLyricsWindow;

#[cfg(not(target_os = "windows"))]
pub struct NativeLyricsWindow;

#[cfg(not(target_os = "windows"))]
impl NativeLyricsWindow {
    pub fn new() -> Self {
        Self
    }
    pub fn update(&mut self, _next: LyricsState) {}
    pub fn poll_events(&self) -> Vec<LyricsEvent> {
        Vec::new()
    }
}
