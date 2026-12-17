//! 设置持久化。
//!
//! 存到 `%APPDATA%\Velo\settings.txt`（一行一个 `key=1/0`）；
//! 首次运行时会只读兼容旧目录 `%APPDATA%\OculanteGPUI\settings.txt`。
//! 故意不用 serde：几个开关和选项，手写解析足够，还能直接人眼编辑。

use std::path::PathBuf;

/// 缩放组合键（`wheel_zoom = false` 时与滚轮配合）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomMod {
    Ctrl,
    Alt,
    Shift,
}

impl ZoomMod {
    pub fn as_str(self) -> &'static str {
        match self {
            ZoomMod::Ctrl => "ctrl",
            ZoomMod::Alt => "alt",
            ZoomMod::Shift => "shift",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ZoomMod::Ctrl => "Ctrl",
            ZoomMod::Alt => "Alt",
            ZoomMod::Shift => "Shift",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Some(ZoomMod::Ctrl),
            "alt" => Some(ZoomMod::Alt),
            "shift" => Some(ZoomMod::Shift),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Prefs {
    /// 深色
    pub dark: bool,
    /// 多图打开走标签栏（false = 独立窗口）
    pub tabs: bool,
    /// 打开时适应窗口（false = 实际大小）
    pub fit: bool,
    /// 显示图片信息卡
    pub info: bool,
    /// 滚轮直接缩放（false = 修饰键 + 滚轮缩放，普通滚轮翻页）
    pub wheel_zoom: bool,
    /// 修饰键 + 滚轮缩放用的修饰键
    pub zoom_mod: ZoomMod,
    /// PDF 左侧栏（目录/书签/缩略图）是否展开
    pub pdf_sidebar: bool,
    /// 启动时自动在后台检查更新
    pub auto_update: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            dark: true,
            tabs: true,
            fit: true,
            info: true,
            wheel_zoom: true,
            zoom_mod: ZoomMod::Ctrl,
            pdf_sidebar: true,
            auto_update: true,
        }
    }
}

fn appdata_base() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(std::env::temp_dir)
}

/// 应用数据目录：`%APPDATA%\Velo`
fn data_dir() -> PathBuf {
    appdata_base().join("Velo")
}

/// 旧品牌（Oculante GPUI）的数据目录，仅用于首次启动时无痛迁移设置与书签
fn legacy_data_dir() -> PathBuf {
    appdata_base().join("OculanteGPUI")
}

fn path() -> PathBuf {
    data_dir().join("settings.txt")
}

fn legacy_path() -> PathBuf {
    legacy_data_dir().join("settings.txt")
}

fn bookmarks_path() -> PathBuf {
    let p = data_dir().join("bookmarks.txt");
    if p.exists() {
        return p;
    }
    let old = legacy_data_dir().join("bookmarks.txt");
    if old.exists() {
        return old;
    }
    p
}

fn window_state_path() -> PathBuf {
    data_dir().join("window.txt")
}

/// 上次关闭/移动窗口时的窗口状态（逻辑像素，窗口内容区左上角 + 尺寸）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowState {
    pub maximized: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn load_window_state() -> Option<WindowState> {
    let text = std::fs::read_to_string(window_state_path()).ok()?;
    let mut maximized = false;
    let mut x = None;
    let mut y = None;
    let mut w = None;
    let mut h = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "maximized" => maximized = matches!(v, "1" | "true" | "on" | "yes"),
            "x" => x = v.parse::<f32>().ok(),
            "y" => y = v.parse::<f32>().ok(),
            "w" => w = v.parse::<f32>().ok(),
            "h" => h = v.parse::<f32>().ok(),
            _ => {}
        }
    }
    let (x, y, w, h) = (x?, y?, w?, h?);
    if !w.is_finite() || !h.is_finite() || w < 320.0 || h < 240.0 {
        return None;
    }
    Some(WindowState { maximized, x, y, w, h })
}

pub fn save_window_state(s: WindowState) {
    if !s.w.is_finite()
        || !s.h.is_finite()
        || !s.x.is_finite()
        || !s.y.is_finite()
        || s.w < 320.0
        || s.h < 240.0
    {
        return;
    }
    let file = window_state_path();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = format!(
        "maximized={}\nx={:.1}\ny={:.1}\nw={:.1}\nh={:.1}\n",
        s.maximized as u8, s.x, s.y, s.w, s.h
    );
    let _ = std::fs::write(file, text);
}

/// 读取某个 PDF 的用户书签页码（从 0 开始）
pub fn load_pdf_bookmarks(path: &std::path::Path) -> Vec<usize> {
    let Ok(text) = std::fs::read_to_string(bookmarks_path()) else {
        return Vec::new();
    };
    let key = path.to_string_lossy();
    for line in text.lines() {
        let Some((p, pages)) = line.split_once('\t') else {
            continue;
        };
        if p != key {
            continue;
        }
        let mut out: Vec<usize> = pages
            .split(',')
            .filter_map(|v| v.trim().parse::<usize>().ok())
            .collect();
        out.sort_unstable();
        out.dedup();
        return out;
    }
    Vec::new()
}

/// 保存某个 PDF 的用户书签页码
pub fn save_pdf_bookmarks(path: &std::path::Path, pages: &[usize]) {
    let key = path.to_string_lossy().to_string();
    let mut lines: Vec<String> = std::fs::read_to_string(bookmarks_path())
        .map(|t| {
            t.lines()
                .filter(|l| !l.is_empty())
                .filter(|l| l.split_once('\t').map(|(p, _)| p != key).unwrap_or(true))
                .map(|l| l.to_string())
                .collect()
        })
        .unwrap_or_default();
    if !pages.is_empty() {
        let mut sorted = pages.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let joined = sorted
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(",");
        lines.push(format!("{key}\t{joined}"));
    }
    let file = bookmarks_path();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, lines.join("\n"));
}

pub fn load() -> Prefs {
    let mut p = Prefs::default();
    let file = if path().exists() { path() } else { legacy_path() };
    let Ok(text) = std::fs::read_to_string(file) else {
        return p;
    };
    let mut has_wheel_default = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let on = matches!(v.trim(), "1" | "true" | "on" | "yes");
        match k.trim() {
            "dark" => p.dark = on,
            "tabs" => p.tabs = on,
            "fit" => p.fit = on,
            "info" => p.info = on,
            "wheel_zoom" => p.wheel_zoom = on,
            "pdf_sidebar" => p.pdf_sidebar = on,
            "auto_update" => p.auto_update = on,
            "wheel_default" => {
                if v.trim() == "zoom" {
                    has_wheel_default = true;
                }
            }
            "zoom_mod" => {
                if let Some(m) = ZoomMod::parse(v) {
                    p.zoom_mod = m;
                }
            }
            _ => {}
        }
    }
    // 旧版设置里 wheel_zoom=0 是当年默认值；现在图片模式默认滚轮缩放，做一次迁移。
    // 之后用户在设置中心主动改成“修饰键+滚轮”时会写入 wheel_default=zoom，按用户选择读取。
    if !has_wheel_default {
        p.wheel_zoom = true;
    }
    p
}

pub fn save(p: Prefs) {
    let file = path();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = format!(
        "# Velo 设置（1=开 0=关）\ndark={}\ntabs={}\nfit={}\ninfo={}\nwheel_zoom={}\nwheel_default=zoom\nzoom_mod={}\npdf_sidebar={}\nauto_update={}\n",
        p.dark as u8,
        p.tabs as u8,
        p.fit as u8,
        p.info as u8,
        p.wheel_zoom as u8,
        p.zoom_mod.as_str(),
        p.pdf_sidebar as u8,
        p.auto_update as u8
    );
    let _ = std::fs::write(file, text);
}

