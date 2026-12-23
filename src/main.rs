//! Velo GPUI — 参考 Arke 视觉语言的看图器重写版。

// 发布程序是 GUI 应用：用 Windows 子系统而不是控制台子系统，
// 否则双击 / 启动 exe 时系统会先弹出一个黑底 CMD 窗口挂在程序后面。
#![windows_subsystem = "windows"]

mod app;
mod components;
mod icc;
mod ipc;
mod meta;
mod ocr;
mod pdf;
mod print;
mod settings;
mod theme;
mod tiff;
mod tiled;
mod translate;
mod update;
mod viewer;

use gpui::{
    App, Bounds, TitlebarOptions, Window, WindowBounds, WindowOptions, actions,
    point, prelude::*, px, size,
};

actions!(
    velo,
    [
        OpenFile,
        PrevImage,
        NextImage,
        ZoomIn,
        ZoomOut,
        FitToWindow,
        ActualSize,
        ToggleInfo,
        ToggleTheme,
        RotateCw,
        RotateCcw,
        ToggleSettings,
        CloseOverlay,
        PrevPage,
        NextPage,
        PrintCurrent,
        OcrCurrent,
        Quit
    ]
);

pub(crate) const TITLEBAR_H: f32 = 42.0;
pub(crate) const BOTTOMBAR_H: f32 = 36.0;
pub(crate) const INFO_W: f32 = 198.0;
pub(crate) const PDF_SIDEBAR_W: f32 = 236.0;
pub(crate) const SETTINGS_W: f32 = 268.0;
/// 图片自身的圆角半径
pub(crate) const STAGE_RADIUS: f32 = 12.0;
/// 画布全出血：预览区直接顶到窗口边缘（标题栏与底栏之间），不再留白
pub(crate) const BODY_PX: f32 = 0.0;
pub(crate) const BODY_PB: f32 = 0.0;
pub(crate) const STAGE_M: f32 = 0.0;
/// 画布可视区的宽 / 高要扣掉的量（四周边距已全部去掉）
pub(crate) const STAGE_INSET_X: f32 = 0.0;
pub(crate) const STAGE_INSET_Y: f32 = 0.0;

/// 统一的窗口参数：优先恢复上次的窗口位置/尺寸，没有记录时按显示器尺寸居中
pub(crate) fn window_options(cx: &App) -> WindowOptions {
    let (mut origin, mut win_size) = match cx.primary_display() {
        Some(d) => {
            let b = d.bounds();
            let bw = f32::from(b.size.width);
            let bh = f32::from(b.size.height);
            let w = bw * 0.72;
            let h = bh * 0.78;
            let x = f32::from(b.origin.x) + (bw - w) / 2.0;
            let y = f32::from(b.origin.y) + (bh - h) / 2.0;
            (point(px(x), px(y)), size(px(w), px(h)))
        }
        None => (point(px(80.), px(60.)), size(px(960.), px(620.))),
    };
    if let Some(saved) = crate::settings::load_window_state() {
        if let Some(d) = cx.primary_display() {
            let b = d.bounds();
            let bx = f32::from(b.origin.x);
            let by = f32::from(b.origin.y);
            let bw = f32::from(b.size.width);
            let bh = f32::from(b.size.height);
            let w = saved.w.clamp(520.0_f32.min(bw), bw);
            let h = saved.h.clamp(340.0_f32.min(bh), bh);
            // 保证窗口有足够区域留在当前显示器内（换过显示器也不会彻底跑出屏幕）
            let x = saved.x.clamp(bx - w + 140.0, bx + bw - 140.0);
            let y = saved.y.clamp(by, by + bh - 80.0);
            origin = point(px(x), px(y));
            win_size = size(px(w), px(h));
        } else {
            origin = point(px(saved.x), px(saved.y));
            win_size = size(px(saved.w), px(saved.h));
        }
    }
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, win_size))),
        titlebar: Some(TitlebarOptions {
            title: Some("Velo".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(520.), px(340.))),
        ..Default::default()
    }
}

/// 给窗口设置标题栏 / 任务栏图标（从 exe 内嵌的 icon 资源加载）
pub(crate) fn set_window_icon(window: &Window) {
    #[cfg(windows)]
    {
        if let Some(hwnd) = native_hwnd(window) {
            unsafe {
                let hmod = w32::GetModuleHandleW(core::ptr::null());
                let big = w32::LoadImageW(
                    hmod,
                    1 as *const u16,
                    w32::IMAGE_ICON,
                    w32::GetSystemMetrics(w32::SM_CXICON),
                    w32::GetSystemMetrics(w32::SM_CYICON),
                    w32::LR_SHARED,
                );
                if !big.is_null() {
                    w32::SendMessageW(hwnd, w32::WM_SETICON, w32::ICON_BIG, big as isize);
                }
                let small = w32::LoadImageW(
                    hmod,
                    1 as *const u16,
                    w32::IMAGE_ICON,
                    w32::GetSystemMetrics(w32::SM_CXSMICON),
                    w32::GetSystemMetrics(w32::SM_CYSMICON),
                    w32::LR_SHARED,
                );
                if !small.is_null() {
                    w32::SendMessageW(hwnd, w32::WM_SETICON, w32::ICON_SMALL, small as isize);
                }
            }
        }
    }
}

/// 最大化和还原。
///
/// gpui 的 `zoom_window()` 在 Windows 上只发 `SW_MAXIMIZE`，再调一次不会还原，
/// 所以这里直接问系统窗口是否已最大化，再决定发最大化还是还原。
pub(crate) fn toggle_maximize(window: &Window) {
    #[cfg(windows)]
    {
        if let Some(hwnd) = native_hwnd(window) {
            unsafe {
                // 用异步版本：从消息处理里同步改窗口状态会让 gpui 的渲染尺寸跟不上
                if w32::IsZoomed(hwnd) != 0 {
                    w32::ShowWindowAsync(hwnd, w32::SW_RESTORE);
                } else {
                    w32::ShowWindowAsync(hwnd, w32::SW_MAXIMIZE);
                }
            }
            return;
        }
    }
    // 非 Windows 或拿不到原生句柄时退回 gpui 自己的实现
    window.zoom_window();
}

/// 把窗口从最小化 / 后台恢复并带到前台（供单实例转发文件时使用）
pub(crate) fn restore_and_focus_window(hwnd: usize) {
    #[cfg(windows)]
    {
        let hwnd = hwnd as *mut core::ffi::c_void;
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if w32::IsIconic(hwnd) != 0 {
                w32::ShowWindowAsync(hwnd, w32::SW_RESTORE);
            } else {
                w32::ShowWindowAsync(hwnd, w32::SW_SHOW);
            }
            w32::SetForegroundWindow(hwnd);
            w32::BringWindowToTop(hwnd);
        }
    }
    #[cfg(not(windows))]
    let _ = hwnd;
}

#[cfg(windows)]
pub(crate) fn window_native_handle(window: &Window) -> Option<usize> {
    native_hwnd(window).map(|h| h as usize)
}

#[cfg(not(windows))]
pub(crate) fn window_native_handle(_window: &Window) -> Option<usize> {
    None
}

/// 最大化窗口（启动时恢复上次最大化状态用）
pub(crate) fn maximize_window(window: &Window) {
    #[cfg(windows)]
    {
        if let Some(hwnd) = native_hwnd(window) {
            unsafe {
                w32::ShowWindowAsync(hwnd, w32::SW_MAXIMIZE);
            }
            return;
        }
    }
    window.zoom_window();
}

/// 开始拖动窗口。
///
/// gpui 0.3 在 Windows 上并没有实现 `start_window_move()`（平台层是空实现），
/// 所以这里自己发一条 `WM_NCLBUTTONDOWN(HTCAPTION)`，让系统接管标题栏拖动。
pub(crate) fn start_window_drag(window: &Window) {
    #[cfg(windows)]
    {
        if let Some(hwnd) = native_hwnd(window) {
            unsafe {
                w32::ReleaseCapture();
                // 用 Post 而不是 Send：Send 会在鼠标消息处理里同步进入系统的移动循环，
                // 容易和 gpui 的事件派发形成重入，Post 只是把消息排进队列，安全得多。
                w32::PostMessageW(hwnd, w32::WM_NCLBUTTONDOWN, w32::HTCAPTION, 0);
            }
            return;
        }
    }
    window.start_window_move();
}

#[cfg(windows)]
pub(crate) fn cursor_pos() -> Option<(i32, i32)> {
    let mut pt = w32::POINT { x: 0, y: 0 };
    let ok = unsafe { w32::GetCursorPos(&mut pt) };
    if ok != 0 {
        Some((pt.x, pt.y))
    } else {
        None
    }
}

#[cfg(windows)]
pub(crate) fn window_origin(window: &Window) -> Option<(i32, i32)> {
    let hwnd = native_hwnd(window)?;
    let mut rect = w32::RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let ok = unsafe { w32::GetWindowRect(hwnd, &mut rect) };
    if ok != 0 {
        Some((rect.left, rect.top))
    } else {
        None
    }
}

#[cfg(windows)]
pub(crate) fn move_window_to(window: &Window, x: i32, y: i32) {
    if let Some(hwnd) = native_hwnd(window) {
        unsafe {
            w32::SetWindowPos(
                hwnd,
                core::ptr::null_mut(),
                x,
                y,
                0,
                0,
                w32::SWP_NOSIZE | w32::SWP_NOZORDER | w32::SWP_NOACTIVATE,
            );
        }
    }
}

#[cfg(windows)]
pub(crate) fn native_hwnd(window: &Window) -> Option<*mut core::ffi::c_void> {
    use raw_window_handle::RawWindowHandle;
    if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) {
        if let RawWindowHandle::Win32(win32) = handle.as_raw() {
            return Some(win32.hwnd.get() as *mut core::ffi::c_void);
        }
    }
    None
}

#[cfg(windows)]
mod w32 {
    use core::ffi::c_void;

    #[repr(C)]
    pub struct POINT {
        pub x: i32,
        pub y: i32,
    }
    #[repr(C)]
    pub struct RECT {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn IsZoomed(hwnd: *mut c_void) -> i32;
        pub fn IsIconic(hwnd: *mut c_void) -> i32;
        pub fn ShowWindowAsync(hwnd: *mut c_void, cmd: i32) -> i32;
        pub fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
        pub fn BringWindowToTop(hwnd: *mut c_void) -> i32;
        pub fn ReleaseCapture() -> i32;
        pub fn PostMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> i32;
        pub fn GetCursorPos(pt: *mut POINT) -> i32;
        pub fn GetWindowRect(hwnd: *mut c_void, rect: *mut RECT) -> i32;
        pub fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
        pub fn LoadImageW(
            instance: *mut c_void,
            name: *const u16,
            kind: u32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> *mut c_void;
        pub fn GetSystemMetrics(index: i32) -> i32;
        pub fn SetWindowPos(
            hwnd: *mut c_void,
            after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }
    pub const SW_MAXIMIZE: i32 = 3;
    pub const SW_SHOW: i32 = 5;
    pub const SW_RESTORE: i32 = 9;
    pub const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    pub const HTCAPTION: usize = 2;
    pub const SWP_NOSIZE: u32 = 0x0001;
    pub const SWP_NOZORDER: u32 = 0x0004;
    pub const SWP_NOACTIVATE: u32 = 0x0010;
    pub const WM_SETICON: u32 = 0x0080;
    pub const ICON_SMALL: usize = 0;
    pub const ICON_BIG: usize = 1;
    pub const IMAGE_ICON: u32 = 1;
    pub const LR_SHARED: u32 = 0x8000;
    pub const SM_CXICON: i32 = 11;
    pub const SM_CYICON: i32 = 12;
    pub const SM_CXSMICON: i32 = 49;
    pub const SM_CYSMICON: i32 = 50;
}

/// 极简 JSON 字符串转义（仅供 --ocr 诊断输出使用）
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn main() {
    let raw_args: Vec<String> = std::env::args().collect();
    // OCR 诊断：velo.exe --ocr <输入文件> [页码] [光栅最长边]，输出 JSON（供调参与覆盖精度核对）
    if raw_args.get(1).map(|s| s == "--ocr").unwrap_or(false) {
        let Some(input) = raw_args.get(2).map(std::path::PathBuf::from) else {
            eprintln!("用法: velo.exe --ocr <文件> [页码] [最大边长]");
            std::process::exit(2);
        };
        let page: usize = raw_args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
        let max_px: u32 = raw_args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
        let Some(model) = crate::ocr::active_model() else {
            eprintln!("未安装 OCR 模型插件");
            std::process::exit(5);
        };
        let ext = input
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let started = std::time::Instant::now();
        let (w, h, result) = if ext == "pdf" {
            match crate::pdf::PdfDocState::open(&input) {
                Ok(state) => {
                    let target = if max_px > 0 { max_px } else { state.ocr_width_for(page.saturating_sub(1)) };
                    match state.render_page_pixels(page.saturating_sub(1), target, true) {
                        Ok(px) => {
                            let mut rgb = Vec::with_capacity(px.width as usize * px.height as usize * 3);
                            for p in px.bgra.chunks_exact(4) {
                                let a = p[3] as u32;
                                let inv = 255 - a;
                                rgb.push(((p[2] as u32 * a + 255 * inv) / 255) as u8);
                                rgb.push(((p[1] as u32 * a + 255 * inv) / 255) as u8);
                                rgb.push(((p[0] as u32 * a + 255 * inv) / 255) as u8);
                            }
                            let res = crate::ocr::recognize_rgb(&rgb, px.width, px.height, &model);
                            (px.width, px.height, res)
                        }
                        Err(e) => (0, 0, Err(e)),
                    }
                }
                Err(e) => (0, 0, Err(e)),
            }
        } else {
            let target = if max_px > 0 { max_px } else { 3000 };
            match crate::viewer::render_thumbnail_rgba(&input, target) {
                Ok(img) => {
                    let (iw, ih) = img.dimensions();
                    let res = crate::ocr::recognize_rgba(&img, &model);
                    (iw, ih, res)
                }
                Err(e) => (0, 0, Err(e)),
            }
        };
        match result {
            Ok(res) => {
                println!(
                    "{{\"file\":{},\"page\":{},\"width\":{},\"height\":{},\"render_ms\":{},\"ocr_ms\":{},\"lines\":{},\"model\":{}}}",
                    json_str(&input.to_string_lossy()),
                    page,
                    w,
                    h,
                    started.elapsed().as_millis().saturating_sub(res.elapsed_ms),
                    res.elapsed_ms,
                    res.lines.len(),
                    json_str(&res.model_name),
                );
                for l in &res.lines {
                    println!(
                        "  {{\"text\":{},\"score\":{:.3},\"box\":[{:.5},{:.5},{:.5},{:.5}],\"em\":{:.5},\"bg\":[{},{},{}],\"fg\":[{},{},{}]}}",
                        json_str(&l.text),
                        l.score,
                        l.x0,
                        l.y0,
                        l.x1,
                        l.y1,
                        l.em,
                        l.bg[0],
                        l.bg[1],
                        l.bg[2],
                        l.fg[0],
                        l.fg[1],
                        l.fg[2],
                    );
                }
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("OCR 失败: {e}");
                std::process::exit(6);
            }
        }
    }
    // 语言检测诊断：velo.exe --detect-lang <文本...>，输出检测到的源语言代码
    if raw_args.get(1).map(|s| s == "--detect-lang").unwrap_or(false) {
        let text = raw_args[2..].join(" ");
        eprintln!("{}", crate::translate::detect_language(&text));
        std::process::exit(0);
    }
    // 文本层诊断：velo.exe --textlayer <PDF> [页码]，输出每行精确坐标（单位：归一化）
    if raw_args.get(1).map(|s| s == "--textlayer").unwrap_or(false) {
        let Some(input) = raw_args.get(2).map(std::path::PathBuf::from) else {
            eprintln!("用法: velo.exe --textlayer <PDF> [页码]");
            std::process::exit(2);
        };
        let page: usize = raw_args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
        match crate::pdf::PdfDocState::open(&input) {
            Ok(state) => {
                let runs = state.text_runs(page.saturating_sub(1));
                // 同时给出吸附到实际墨迹后的框，方便核对覆盖位置（--textlayer 的 snap 字段）
                let mut boxes: Vec<[f32; 4]> = runs.iter().map(|r| r.rect).collect();
                let ems: Vec<f32> = runs.iter().map(|r| r.em).collect();
                let target = state.ocr_width_for(page.saturating_sub(1));
                if let Ok(px) = state.render_page_pixels(page.saturating_sub(1), target, true) {
                    let mut rgb = Vec::with_capacity(px.width as usize * px.height as usize * 3);
                    for p in px.bgra.chunks_exact(4) {
                        rgb.push(p[2]);
                        rgb.push(p[1]);
                        rgb.push(p[0]);
                    }
                    crate::ocr::snap_boxes_to_ink(&rgb, px.width, px.height, &mut boxes, &ems);
                    crate::ocr::absorb_left_ticks(&rgb, px.width, px.height, &mut boxes, &ems);
                }
                println!(
                    "{{\"file\":{},\"page\":{},\"runs\":{}}}",
                    json_str(&input.to_string_lossy()),
                    page,
                    runs.len()
                );
                for (r, b) in runs.iter().zip(boxes.iter()) {
                    println!(
                        "  {{\"text\":{},\"rect\":[{:.5},{:.5},{:.5},{:.5}],\"em\":{:.5},\"snap\":[{:.5},{:.5},{:.5},{:.5}]}}",
                        json_str(&r.text),
                        r.rect[0],
                        r.rect[1],
                        r.rect[2],
                        r.rect[3],
                        r.em,
                        b[0],
                        b[1],
                        b[2],
                        b[3]
                    );
                }
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("打开失败: {e}");
                std::process::exit(6);
            }
        }
    }

    // 资源管理器缩略图提供程序调用：velo.exe --thumb <输入文件> <输出.bmp> <最长边像素>
    if raw_args.get(1).map(|s| s == "--thumb").unwrap_or(false) {
        let code = if raw_args.len() >= 5 {
            let input = std::path::Path::new(&raw_args[2]);
            let output = std::path::Path::new(&raw_args[3]);
            let max_px = raw_args[4].parse::<u32>().unwrap_or(256);
            match crate::viewer::render_thumbnail_rgba(input, max_px) {
                Ok(img) => match crate::viewer::write_thumbnail_bmp(output, &img) {
                    Ok(()) => 0,
                    Err(_) => 4,
                },
                Err(_) => 3,
            }
        } else {
            2
        };
        std::process::exit(code);
    }
    let initial_paths: Vec<std::path::PathBuf> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .map(std::path::PathBuf::from)
        .filter(|p| p.exists())
        .collect();
    let prefs = crate::settings::load();
    // 标签模式下，如果已有 Velo 实例在运行，把文件交给它作为新标签打开
    if prefs.tabs && !initial_paths.is_empty() && ipc::send_paths(&initial_paths) {
        return;
    }
    let ipc_rx = ipc::start_server();
    let restore_maximized = crate::settings::load_window_state()
        .map(|s| s.maximized)
        .unwrap_or(false);

    gpui_platform::application().run(move |cx: &mut App| {
        // 关闭 ClearType 次像素渲染，统一用灰度抗锯齿：
        // 覆盖在页面上的 OCR/文本层文字在缩小视图里会出现彩色边纹（蓝/橙竖条），
        // 灰度抗锯齿在任何缩放下都是干净的黑白过渡。
        cx.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale);
        cx.bind_keys([
            gpui::KeyBinding::new("ctrl-o", OpenFile, None),
            gpui::KeyBinding::new("left", PrevImage, None),
            gpui::KeyBinding::new("right", NextImage, None),
            gpui::KeyBinding::new("=", ZoomIn, None),
            gpui::KeyBinding::new("+", ZoomIn, None),
            gpui::KeyBinding::new("-", ZoomOut, None),
            gpui::KeyBinding::new("f", FitToWindow, None),
            gpui::KeyBinding::new("1", ActualSize, None),
            gpui::KeyBinding::new("i", ToggleInfo, None),
            gpui::KeyBinding::new("t", ToggleTheme, None),
            gpui::KeyBinding::new("r", RotateCw, None),
            gpui::KeyBinding::new("shift-r", RotateCcw, None),
            gpui::KeyBinding::new("ctrl-,", ToggleSettings, None),
            gpui::KeyBinding::new("escape", CloseOverlay, None),
            gpui::KeyBinding::new("pageup", PrevPage, None),
            gpui::KeyBinding::new("pagedown", NextPage, None),
            gpui::KeyBinding::new("ctrl-p", PrintCurrent, None),
            gpui::KeyBinding::new("ctrl-shift-o", OcrCurrent, None),
        ]);

        // 按显示器实际尺寸算窗口（避免高 DPI 下窗口溢出屏幕）
        let opts = window_options(cx);
        let rx_slot = std::rc::Rc::new(std::cell::RefCell::new(Some(ipc_rx)));
        let paths_for_open = initial_paths.clone();
        let opened = cx.open_window(opts, move |window, cx| {
            set_window_icon(window);
            let ipc_hwnd = window_native_handle(window);
            if restore_maximized {
                maximize_window(window);
            }
            let view = cx.new(|cx| app::Velo::new(cx));
            let rx = rx_slot.borrow_mut().take();
            view.update(cx, |this, cx| {
                if !paths_for_open.is_empty() {
                    this.open_paths(paths_for_open.clone(), cx);
                }
                if let Some(rx) = rx {
                    this.attach_ipc(rx, ipc_hwnd, cx);
                }
            });
            view
        });
        opened.detach();
        cx.activate(true);
    });
}

