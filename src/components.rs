//! 自绘控件。全部用 div 组合，不依赖图标字体（避免缺字形）。
//!
//! 可点击控件都带 `id`：GPUI 的 `on_click` 只存在于 `Stateful<Div>` 上。

use gpui::{AnyView, App, Context, Div, Render, SharedString, Stateful, Window, div, prelude::*, px, rgb};

use crate::theme::Palette;

// ---------- 内嵌单色矢量图标（SVG 作为 alpha 蒙版，由 text_color 着色） ----------
pub const ICO_PRINT: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 5.7V2.6h7v3.1"/><rect x="1.8" y="5.1" width="12.4" height="6.9" rx="1.6"/><path d="M4.5 9.7h7v3.7h-7z"/><path d="M6.3 11.5h3.4"/></g><circle cx="11.6" cy="7.4" r="0.65" fill="#000"/></svg>"##;

pub const ICO_TOC: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="none" stroke="#000" stroke-width="1.35" stroke-linecap="round"><path d="M5.5 3.4h8M5.5 8h8M5.5 12.6h8"/></g><g fill="#000"><circle cx="2.5" cy="3.4" r="0.95"/><circle cx="2.5" cy="8" r="0.95"/><circle cx="2.5" cy="12.6" r="0.95"/></g></svg>"##;

pub const ICO_BOOKMARK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M4.3 2.4h7.4v11.2L7.99 11.1 4.3 13.6z" fill="none" stroke="#000" stroke-width="1.35" stroke-linejoin="round"/></svg>"##;

pub const ICO_THUMBS: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="none" stroke="#000" stroke-width="1.3"><rect x="2.2" y="2.2" width="4.8" height="4.8" rx="1"/><rect x="9" y="2.2" width="4.8" height="4.8" rx="1"/><rect x="2.2" y="9" width="4.8" height="4.8" rx="1"/><rect x="9" y="9" width="4.8" height="4.8" rx="1"/></g></svg>"##;

pub const ICO_SPLIT: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="none" stroke="#000" stroke-width="1.35" stroke-linejoin="round"><rect x="1.8" y="2.4" width="5.2" height="11.2" rx="1.3"/><rect x="9" y="2.4" width="5.2" height="11.2" rx="1.3"/></g></svg>"##;

pub const ICO_LINK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="none" stroke="#000" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><path d="M6.67 8.67a3.33 3.33 0 0 0 5.03.36l2-2a3.33 3.33 0 0 0-4.71-4.71L7.84 3.46"/><path d="M9.33 7.33a3.33 3.33 0 0 0-5.03-.36l-2 2a3.33 3.33 0 0 0 4.71 4.71l1.14-1.14"/></g></svg>"##;

pub const ICO_UNLINK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="none" stroke="#000" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><path d="M12.58 8.15 13.7 7.03a3.3 3.3 0 0 0-.08-4.67 3.3 3.3 0 0 0-4.6 0l-1.12 1.12"/><path d="M3.42 7.85 2.3 8.97a3.3 3.3 0 0 0 .08 4.67 3.3 3.3 0 0 0 4.6 0l1.12-1.12"/><path d="M5.4 1.5v2M1.5 5.4h2M10.6 12.5v2M12.5 10.6h2"/></g></svg>"##;

/// 把内嵌 SVG 渲染为指定尺寸、指定颜色的单色图标
pub fn icon_svg(data: &'static [u8], size: f32, color: gpui::Rgba) -> gpui::Svg {
    gpui::svg()
        .data(data)
        .size(px(size))
        .text_color(color)
}

/// 图标按钮（26×26）：和 icon_btn 同样的交互态，但图标由调用方传入，支持自定义矢量图标
pub fn icon_tile(pal: Palette, id: &'static str, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(26.))
        .rounded(px(7.))
        .bg(if active { pal.active } else { pal.pane.opacity(0.0) })
        .cursor_pointer()
        .hover(move |s| s.bg(pal.hover))
}

/// 悬浮提示气泡视图（纯文字，深色高对比，明暗主题通用）
struct TipView {
    text: SharedString,
    dark: bool,
}

impl Render for TipView {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(9.))
            .py(px(5.))
            .rounded(px(7.))
            .bg(if self.dark { rgb(0x2a2a30) } else { rgb(0x1d1d22) })
            .border_1()
            .border_color(gpui::rgba(0xffffff1f))
            .text_color(rgb(0xf4f4f7))
            .text_size(px(11.))
            .child(self.text.clone())
    }
}

/// 控制按钮悬浮时弹出的功能提示（原生 tooltip）
pub fn tip(
    text: impl Into<SharedString>,
    dark: bool,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_w, cx| {
        let t = text.clone();
        cx.new(move |_| TipView { text: t, dark }).into()
    }
}

/// 给可点击控件挂工具提示的扩展方法
pub trait TipExt {
    fn tip(self, text: impl Into<SharedString>, dark: bool) -> Self;
}

impl TipExt for Stateful<Div> {
    fn tip(self, text: impl Into<SharedString>, dark: bool) -> Self {
        self.tooltip(tip(text, dark))
    }
}

/// 面板卡：Arke 那种浮在近黑底上的圆角卡
///
/// 画布改成全出血后主界面不再用它，保留给设置中心 / 未来的分栏面板复用。
#[allow(dead_code)]
pub fn pane(pal: Palette) -> Div {
    // 注意：这里不要用 `h_full()`。GPUI 里百分比高度在「父级高度由 flex 得到」的链路上
    // 会解析成 auto，导致面板缩成内容高度（画布高度跟着图片高度跑）。交给调用方的
    // `flex_1()` 在纵向布局里撑开。
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .rounded(px(12.))
        .bg(pal.pane)
        .border_1()
        .border_color(pal.border)
        .overflow_hidden()
}

/// 面板顶栏：34 高，底部一条几乎看不见的分隔线
///
/// 顶部操作栏已挪到底部，此控件保留给未来的分栏面板复用。
#[allow(dead_code)]
pub fn pane_header(pal: Palette) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .h(px(34.))
        .px(px(7.))
        .border_b_1()
        .border_color(pal.hairline)
}

/// 面板内的小节标题
#[allow(dead_code)]
pub fn pane_label(pal: Palette, text: &'static str) -> Div {
    div()
        .flex_1()
        .min_w(px(0.))
        .px(px(2.))
        .text_size(px(11.5))
        .text_color(pal.ink_muted)
        .overflow_hidden()
        .child(text)
}

/// 细线图标按钮 22×22
pub fn icon_btn(pal: Palette, id: &'static str, glyph: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(26.))
        .rounded(px(7.))
        .text_size(px(13.))
        .text_color(pal.ink_muted)
        .cursor_pointer()
        .hover(move |s| s.bg(pal.hover).text_color(pal.ink))
        .child(glyph)
}

/// 文字按钮，可带选中态
pub fn text_btn(
    pal: Palette,
    id: &'static str,
    label: &'static str,
    active: bool,
) -> Stateful<Div> {
    let bg = if active { pal.active } else { pal.pane.opacity(0.0) };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(26.))
        .px(px(8.))
        .rounded(px(7.))
        .bg(bg)
        .text_size(px(11.5))
        .text_color(if active { pal.ink } else { pal.ink_muted })
        .cursor_pointer()
        .hover(move |s| s.bg(pal.hover).text_color(pal.ink))
        .child(label)
}

/// 数值胶囊（缩放比例）
#[allow(dead_code)]
pub fn chip(pal: Palette, text: String) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(px(20.))
        .px(px(8.))
        .rounded(px(6.))
        .bg(pal.pane_alt)
        .text_size(px(10.))
        .text_color(pal.ink_muted)
        .child(text)
}

/// 左侧导航行：细线图标 + 文字，28 高
pub fn rail_item(
    pal: Palette,
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    selected: bool,
) -> Stateful<Div> {
    let bg = if selected { pal.active } else { pal.pane.opacity(0.0) };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(28.))
        .px(px(7.))
        .rounded(px(7.))
        .bg(bg)
        .cursor_pointer()
        .hover(move |s| s.bg(pal.hover))
        .child(
            div()
                .flex_none()
                .w(px(14.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .text_color(if selected { pal.accent } else { pal.ink_faint })
                .child(glyph),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(11.5))
                .text_color(if selected { pal.ink } else { pal.ink_muted })
                .overflow_hidden()
                .text_ellipsis()
                .child(label),
        )
}

/// 文件列表行：格式色块 + 文件名 + 右侧灰色元信息。
///
/// 当前界面已移除文件栏，此控件保留给缩略图 / 列表视图回归时复用。
#[allow(dead_code)]
pub fn list_row(
    pal: Palette,
    id: impl Into<gpui::ElementId>,
    ext: &str,
    name: String,
    meta: String,
    selected: bool,
) -> Stateful<Div> {
    let tint = crate::theme::fmt_color(ext);
    let letter: String = ext.chars().next().unwrap_or('?').to_uppercase().to_string();
    let bg = if selected { pal.active } else { pal.pane.opacity(0.0) };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(28.))
        .px(px(7.))
        .rounded(px(6.))
        .bg(bg)
        .cursor_pointer()
        .hover(move |s| s.bg(pal.hover))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(15.))
                .rounded(px(4.))
                .bg(tint.opacity(0.20))
                .text_size(px(8.5))
                .text_color(tint)
                .child(letter),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(11.5))
                .text_color(if selected { pal.ink } else { pal.ink_muted })
                .overflow_hidden()
                .text_ellipsis()
                .child(name),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(10.))
                .text_color(pal.ink_faint)
                .child(meta),
        )
}

/// 信息面板一行：上标签、下取值
pub fn kv(pal: Palette, key: &'static str, value: String) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .py(px(7.))
        .border_b_1()
        .border_color(pal.hairline)
        .child(div().text_size(px(10.)).text_color(pal.ink_faint).child(key))
        .child(
            div()
                .w_full()
                .text_size(px(11.5))
                .text_color(pal.ink)
                .overflow_hidden()
                .text_ellipsis()
                .child(value),
        )
}

/// 紧凑键值行：左边固定宽度的标签 + 右边值，一行一条参数
///
/// 信息卡要放位深 / 通道 / DPI / 直方图这些，用 `kv`（两行式）会撑得太高。
pub fn kv_row(pal: Palette, key: &'static str, value: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .py(px(1.5))
        .border_b_1()
        .border_color(pal.hairline)
        .child(
            div()
                .flex_none()
                .w(px(36.))
                .text_size(px(8.5))
                .text_color(pal.ink_faint)
                .child(key),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(9.5))
                .text_color(pal.ink)
                .overflow_hidden()
                .text_ellipsis()
                .child(value),
        )
}

/// 胶囊开关
pub fn toggle(pal: Palette, id: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .w(px(40.))
        .h(px(22.))
        .rounded(px(11.))
        .bg(if on { pal.accent } else { pal.pane_alt })
        .border_1()
        .border_color(if on { pal.accent } else { pal.border })
        .cursor_pointer()
        .child(
            div()
                .flex_none()
                .ml(px(if on { 19. } else { 2. }))
                .size(px(16.))
                .rounded(px(8.))
                .bg(rgb(0xffffff)),
        )
}

/// 强调按钮
pub fn primary_button(pal: Palette, id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(30.))
        .px(px(16.))
        .rounded(px(8.))
        .bg(pal.accent)
        .text_color(rgb(0xffffff))
        .text_size(px(11.5))
        .cursor_pointer()
        .hover(move |s| s.bg(pal.accent.opacity(0.85)))
        .child(label)
}

/// 窗口控制按钮
pub fn win_button(pal: Palette, id: &'static str, glyph: &'static str, danger: bool) -> Stateful<Div> {
    let hover_bg = if danger { pal.danger } else { pal.hover };
    let hover_fg = if danger { rgb(0xffffff) } else { pal.ink };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(30.))
        .h(px(30.))
        .rounded(px(8.))
        .text_size(px(12.))
        .text_color(pal.ink_faint)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .child(glyph)
}


