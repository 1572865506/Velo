//! 主题令牌：照 Arke 的层次做「地面 / 面板 / 内嵌面 / 舞台」四级。
//!
//! Arke 的观感要点：近黑地面、比地面略亮的面板卡、极低对比的 1px 描边、
//! 只有强调件才用彩色。这里照抄这套层级，强调色仍用冷蓝。

use gpui::{Rgba, rgb, rgba};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
}

impl Mode {
    pub fn toggled(self) -> Mode {
        match self {
            Mode::Dark => Mode::Light,
            Mode::Light => Mode::Dark,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    /// 窗口底色（面板之间的缝）
    pub ground: Rgba,
    /// 面板卡
    pub pane: Rgba,
    /// 面板内嵌面（输入框 / 胶囊 / hover 底）
    pub pane_alt: Rgba,
    /// 看图区
    pub stage: Rgba,
    /// 面板外描边
    pub border: Rgba,
    /// 面板内的分隔线
    pub hairline: Rgba,
    pub ink: Rgba,
    pub ink_muted: Rgba,
    pub ink_faint: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub hover: Rgba,
    pub active: Rgba,
    pub danger: Rgba,
}

pub const ACCENT: u32 = 0x0078d4;

pub fn palette(mode: Mode) -> Palette {
    match mode {
        Mode::Dark => Palette {
            ground: rgb(0x0a0a0c),
            pane: rgb(0x121215),
            pane_alt: rgb(0x1b1b20),
            stage: rgb(0x07070a),
            border: rgba(0xffffff14),
            hairline: rgba(0xffffff0a),
            ink: rgb(0xe9e9ee),
            ink_muted: rgb(0xa2a2ac),
            ink_faint: rgb(0x6c6c76),
            accent: rgb(ACCENT),
            accent_soft: rgba(0x0078d430),
            hover: rgba(0xffffff0a),
            active: rgba(0xffffff14),
            danger: rgb(0xe5484d),
        },
        Mode::Light => Palette {
            ground: rgb(0xe9e9ec),
            pane: rgb(0xffffff),
            pane_alt: rgb(0xf2f2f4),
            stage: rgb(0xf1f1f4),
            border: rgba(0x00000012),
            hairline: rgba(0x0000000a),
            ink: rgb(0x17171a),
            ink_muted: rgb(0x5f6368),
            ink_faint: rgb(0x9aa0a6),
            accent: rgb(ACCENT),
            accent_soft: rgba(0x0078d41f),
            hover: rgba(0x00000008),
            active: rgba(0x00000012),
            danger: rgb(0xd0303a),
        },
    }
}

/// 文件类型图标底色：按格式分组着色，克制地只染小方块
pub fn fmt_color(ext: &str) -> Rgba {
    match ext {
        "png" => rgb(0x6ba7e8),
        "jpg" | "jpeg" => rgb(0xe0a33e),
        "webp" => rgb(0x4a9eea),
        "gif" => rgb(0xd969c4),
        "bmp" | "tif" | "tiff" => rgb(0x8a8cf0),
        "svg" | "emf" => rgb(0x43b581),
        "ico" => rgb(0xd9a44a),
        "hdr" | "exr" => rgb(0xe07a5f),
        "avif" => rgb(0x5fb8a6),
        _ => rgb(0x8b8b95),
    }
}