//! 主视图：单画布 + 底部操作栏 + 右下鸟瞰图/信息卡 + 标签栏或独立窗口两种多图模式。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use std::sync::mpsc::Receiver;

use gpui::{
    App, ClickEvent, ClipboardItem, Context, Div, ExternalPaths, FocusHandle, Image, ImageFormat, IntoElement,
    MouseButton, ObjectFit, ParentElement, PathPromptOptions, Pixels, Point, ScrollDelta, ScrollEvent,
    ScrollHandle, Styled, Window, div, img, point, prelude::*, px, rgb,
};

use crate::components as c;
use crate::components::TipExt;
use crate::settings::ZoomMod;
use crate::theme::{Mode, Palette, fmt_color, palette};
use crate::viewer::{self, Loaded};
use crate::{
    ActualSize, CloseOverlay, FitToWindow, NextImage, NextPage, OpenFile, PrevImage, PrevPage,
    PrintCurrent, RotateCcw, RotateCw, ToggleInfo, ToggleSettings, ToggleTheme, ZoomIn, ZoomOut,
    OcrCurrent,
};

/// 多图打开方式
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// 一个窗口里用标签栏切换
    Tabs,
    /// 每张图独立一个窗口
    Windows,
}

/// 顶部搜索的一处命中：PDF 命中是页码 + 归一化高亮矩形；图片文件名命中是同级目录序号
#[derive(Clone)]
struct SearchHit {
    page: usize,
    rects: Vec<[f32; 4]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchKind {
    None,
    Pdf,
    Image,
}

/// PDF 左侧栏的两个独立功能页
#[derive(Clone, Copy, PartialEq, Eq)]
enum PdfSideTab {
    /// 文档自带的目录（PDF 大纲）
    Directory,
    /// 用户书签
    Bookmarks,
    /// 页面缩略图预览
    Thumbnails,
}

/// 图片编辑：裁切框拖动手柄
#[derive(Clone, Copy)]
enum CropDragMode {
    New,
    Move,
    ResizeTL,
    ResizeTR,
    ResizeBL,
    ResizeBR,
}

#[derive(Clone, Copy)]
struct CropDrag {
    mode: CropDragMode,
    start_img: (f32, f32),
    orig: [f32; 4],
}

/// PDF 文本层中的位置：页号 + 该页字符下标
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PdfPos {
    page: usize,
    idx: usize,
}

/// PDF 鼠标框选范围（anchor 是按下位置，focus 是当前拖动位置）
#[derive(Clone, Copy)]
struct PdfSelection {
    anchor: PdfPos,
    focus: PdfPos,
}

/// 高倍缩放时的 PDF 视口局部渲染批次标识（页面 + 整页虚拟像素尺寸 + 可见区域像素框）
#[derive(Clone, PartialEq, Eq)]
struct PdfCropKey {
    doc: u64,
    page: usize,
    page_px_w: u32,
    page_px_h: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

/// 一块已渲染好的可见区域图片，位置用页面内的逻辑坐标记录
#[derive(Clone)]
struct PdfCropRender {
    image: Arc<gpui::RenderImage>,
    left: f32,
    top: f32,
    w: f32,
    h: f32,
    /// 该局部图对应的整页虚拟像素尺寸；缩放改变后旧图不再适用
    full_w: u32,
    full_h: u32,
}

/// PDF 页面显示缓存：记录光栅化时的实际像素宽度，缩放变化后可判断是否需要重光栅化。
#[derive(Clone)]
struct PdfPageRender {
    width: u32,
    image: Arc<gpui::RenderImage>,
}

/// 目标像素宽与缓存宽相差超过这个范围时，按最新显示尺寸在后台重新光栅化。
/// 允许一档以内的轻微缩放直接复用，避免滚轮连续缩放时频繁重绘。
fn pdf_render_width_needs_update(cached_w: u32, target_w: u32) -> bool {
    let cached = cached_w.max(1) as f32;
    let target = target_w.max(1) as f32;
    target > cached * 1.10 || target < cached * 0.85
}

/// PDF 连续页面流的可滚动范围：内容比窗口高时按文档范围滚动；
/// 内容比窗口矮时也允许在窗口范围内拖动，但不能把页面拖出窗口。
fn pdf_scroll_bounds(total_h: f32, view_h: f32) -> (f32, f32) {
    let d = total_h - view_h;
    if d > 0.0 {
        (0.0, d)
    } else {
        // 内容比窗口矮时整组页面居中锁定，不允许上下拖动，避免被拖到窗口边缘
        (0.0, 0.0)
    }
}


/// 归一化矩形在视图旋转后的显示坐标中重新表达（rot 为顺时针角度）
fn pdf_rect_display(r: [f32; 4], rot: u16) -> [f32; 4] {
    match ((rot % 360) / 90) * 90 {
        90 => [1.0 - r[3], r[0], 1.0 - r[1], r[2]],
        180 => [1.0 - r[2], 1.0 - r[3], 1.0 - r[0], 1.0 - r[1]],
        270 => [r[1], 1.0 - r[2], r[3], 1.0 - r[0]],
        _ => r,
    }
}

/// 显示坐标中的页面归一化点 → 未旋转原页坐标（文本选择/搜索命中使用原页坐标）
fn pdf_point_orig(nx: f32, ny: f32, rot: u16) -> (f32, f32) {
    match ((rot % 360) / 90) * 90 {
        90 => (ny, 1.0 - nx),
        180 => (1.0 - nx, 1.0 - ny),
        270 => (1.0 - ny, nx),
        _ => (nx, ny),
    }
}

/// PDF 模式下 Loaded 仅作为“已加载”状态与基础排版尺寸的载体，实际页面贴图走 pdf_pages / RenderImage
fn pdf_placeholder_image() -> Arc<Image> {
    let png = viewer::encode_png_bytes(&image::RgbaImage::from_pixel(
        1,
        1,
        image::Rgba([255, 255, 255, 255]),
    ));
    Arc::new(Image::from_bytes(ImageFormat::Png, png))
}

/// 适应窗口时页面在屏幕物理像素下的宽度（用于判断初始/适应渲染是否足够清晰）
fn pdf_fit_pixel_width(
    st: &crate::pdf::PdfDocState,
    page: usize,
    rot: u16,
    stage_w: f32,
    stage_h: f32,
    dpr: f32,
) -> u32 {
    let (dw, dh) = st.display_size_for_rot(page, rot);
    let (dw, dh) = (dw.max(1) as f32, dh.max(1) as f32);
    let max_w = stage_w.max(1.0) * dpr.max(1.0);
    let max_h = stage_h.max(1.0) * dpr.max(1.0);
    let fit_w = max_w.min(max_h * dw / dh);
    fit_w
        .round()
        .clamp(
            crate::pdf::MIN_RENDER_WIDTH as f32,
            st.max_render_width_rot(page, rot)
                .max(crate::pdf::MIN_RENDER_WIDTH as f32),
        ) as u32
}

/// 页面按给定显示逻辑宽度呈现时的物理像素光栅宽度（受整页最大像素预算限制）
fn pdf_target_width_for(
    st: &crate::pdf::PdfDocState,
    page: usize,
    rot: u16,
    display_logical_w: f32,
    dpr: f32,
) -> u32 {
    let min_w = crate::pdf::MIN_RENDER_WIDTH as f32;
    let max_w = st.max_render_width_rot(page, rot).max(min_w);
    let want = (display_logical_w.max(1.0) * dpr.max(1.0)).round();
    want.clamp(min_w, max_w) as u32
}

/// 超高倍缩放时的矢量图视口局部重绘批次标识
#[derive(Clone, PartialEq, Eq)]
struct VecCropKey {
    tab_uid: u64,
    full_w: u32,
    full_h: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

/// 矢量图局部重绘结果，位置用图片逻辑坐标记录
#[derive(Clone)]
struct VecCropRender {
    image: Arc<Image>,
    left: f32,
    top: f32,
    w: f32,
    h: f32,
}

/// 大图分块渲染中当前已解码的视口位图（覆盖原图旋转后坐标系中的一块矩形）
#[derive(Clone)]
struct TiledBitmap {
    image: Arc<gpui::RenderImage>,
    ox: f32,
    oy: f32,
    ow: f32,
    oh: f32,
    rot: u16,
    chan: viewer::Channel,
    lod_milli: u32,
}

/// 大图分块渲染状态：整图只保留一张低清概览贴图，其余按视口区域后台按需解码
struct TiledState {
    src: Arc<crate::tiled::TiledSource>,
    /// 概览贴图变体缓存（旋转 + 通道处理后的）
    overview: Option<(u16, viewer::Channel, Arc<gpui::RenderImage>)>,
    /// 最近一次解码完成的视口区域贴图
    bitmap: Option<TiledBitmap>,
    /// 正在后台解码的请求代次
    pending_gen: u64,
    /// 当前是否已有解码任务在跑
    pending: bool,
    /// 最近一次渲染请求的可见区域（后台任务完成后据此判断要不要继续解码）
    wanted: Option<crate::tiled::RegionRequest>,
    /// 上次解码失败的请求，避免每帧重试
    failed: Option<crate::tiled::RegionRequest>,
}

impl TiledState {
    fn new(src: Arc<crate::tiled::TiledSource>) -> Self {
        Self {
            src,
            overview: None,
            bitmap: None,
            pending_gen: 0,
            pending: false,
            wanted: None,
            failed: None,
        }
    }
}

fn chan_code(c: viewer::Channel) -> u8 {
    match c {
        viewer::Channel::Rgb => 0,
        viewer::Channel::Red => 1,
        viewer::Channel::Green => 2,
        viewer::Channel::Blue => 3,
        viewer::Channel::Gray => 4,
    }
}

fn code_to_chan(code: u8) -> viewer::Channel {
    match code {
        1 => viewer::Channel::Red,
        2 => viewer::Channel::Green,
        3 => viewer::Channel::Blue,
        4 => viewer::Channel::Gray,
        _ => viewer::Channel::Rgb,
    }
}

/// 大图分块渲染：拿到概览贴图（按当前旋转 / 通道缓存变体）
fn ensure_tiled_overview_impl(
    tabs: &mut Vec<Tab>,
    slot: usize,
    src: &Arc<crate::tiled::TiledSource>,
    rot: u16,
    chan: viewer::Channel,
) -> Option<Arc<gpui::RenderImage>> {
    let tab = tabs.get_mut(slot)?;
    if tab.tiled.as_ref().map(|t| t.src.id) != Some(src.id) {
        tab.tiled = Some(TiledState::new(src.clone()));
    }
    let ts = tab.tiled.as_mut()?;
    if let Some((r, c, im)) = &ts.overview {
        if *r == rot && *c == chan {
            return Some(im.clone());
        }
    }
    let im = crate::tiled::make_overview_variant(src, rot, chan_code(chan));
    ts.overview = Some((rot, chan, im.clone()));
    Some(im)
}

/// 根据当前显示框与画布，算出视口内实际可见的原图区域（旋转后坐标）
#[allow(clippy::too_many_arguments)]
fn tiled_visible_request(
    vw: f32,
    vh: f32,
    disp_w: f32,
    disp_h: f32,
    box_left: f32,
    box_top: f32,
    stage_w: f32,
    stage_h: f32,
    rot: u16,
    chan: viewer::Channel,
    dpr: f32,
) -> Option<crate::tiled::RegionRequest> {
    if vw <= 0.0 || vh <= 0.0 || disp_w <= 0.0 || disp_h <= 0.0 {
        return None;
    }
    let vx0 = (-box_left).max(0.0);
    let vx1 = (stage_w - box_left).min(disp_w);
    let vy0 = (-box_top).max(0.0);
    let vy1 = (stage_h - box_top).min(disp_h);
    if vx1 - vx0 < 1.0 || vy1 - vy0 < 1.0 {
        return None;
    }
    let x0 = (((vx0 / disp_w) * vw).floor().clamp(0.0, vw - 1.0)) as u32;
    let y0 = (((vy0 / disp_h) * vh).floor().clamp(0.0, vh - 1.0)) as u32;
    let x1 = (((vx1 / disp_w) * vw).ceil().clamp(0.0, vw)) as u32;
    let y1 = (((vy1 / disp_h) * vh).ceil().clamp(0.0, vh)) as u32;
    let x1 = x1.max(x0 + 1);
    let y1 = y1.max(y0 + 1);
    let scale = disp_w / vw;
    // 输出分辨率不超过源图 1:1（再放大交给 GPU 双线性），同时限制单次解码像素总量
    let mut lod_milli = ((scale * dpr.max(1.0)).min(1.0) * 1000.0).round();
    let (rw, rh) = ((x1 - x0) as f64, (y1 - y0) as f64);
    let mut lod = f64::from(lod_milli.clamp(1.0, 1000.0)) / 1000.0;
    const MAX_PIXELS: f64 = 14_000_000.0;
    if rw * lod * rh * lod > MAX_PIXELS {
        lod = (MAX_PIXELS / (rw * rh)).sqrt();
        lod_milli = (lod * 1000.0).round() as f32;
    }
    Some(crate::tiled::RegionRequest {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
        rot: rot % 360,
        chan: chan_code(chan),
        lod_milli: lod_milli.clamp(1.0, 1000.0) as u32,
    })
}

/// 解码时在可见区域四周多解一圈，平移一点时不需要重新解码
fn expand_tiled_request(
    req: &crate::tiled::RegionRequest,
    full_w: u32,
    full_h: u32,
) -> crate::tiled::RegionRequest {
    let mx = (req.w / 4).max(32);
    let my = (req.h / 4).max(32);
    let x0 = req.x.saturating_sub(mx);
    let y0 = req.y.saturating_sub(my);
    let x1 = (req.x + req.w + mx).min(full_w);
    let y1 = (req.y + req.h + my).min(full_h);
    let x1 = x1.max((x0 + 1).min(full_w));
    let y1 = y1.max((y0 + 1).min(full_h));
    let mut out = req.clone();
    out.x = x0;
    out.y = y0;
    out.w = (x1 - x0).max(1);
    out.h = (y1 - y0).max(1);
    // 扩大区域后按总像素上限重新压一下 lod
    const MAX_PIXELS: f64 = 14_000_000.0;
    let lod = out.lod_milli as f64 / 1000.0;
    let px = out.w as f64 * lod * out.h as f64 * lod;
    if px > MAX_PIXELS {
        let l = (MAX_PIXELS / (out.w as f64 * out.h as f64)).sqrt();
        out.lod_milli = ((l * 1000.0).round() as u32).clamp(1, out.lod_milli.max(1));
    }
    out
}

/// 当前位图是否已经足以显示这一帧（分辨率接近且覆盖可见区域）
fn tiled_bitmap_ok(bmp: &TiledBitmap, req: &crate::tiled::RegionRequest) -> bool {
    if bmp.rot != req.rot || chan_code(bmp.chan) != req.chan {
        return false;
    }
    if bmp.lod_milli * 100 < req.lod_milli * 70 {
        return false;
    }
    let eps = 0.75;
    bmp.ox <= req.x as f32 + eps
        && bmp.oy <= req.y as f32 + eps
        && bmp.ox + bmp.ow >= (req.x + req.w) as f32 - eps
        && bmp.oy + bmp.oh >= (req.y + req.h) as f32 - eps
}

/// 右键菜单动作
#[derive(Clone, Copy)]
enum CtxAction {
    OpenFile,
    Fit,
    ActualSize,
    ZoomIn,
    ZoomOut,
    RotateCw,
    RotateCcw,
    ToggleInfo,
    ToggleTheme,
    OpenSettings,
    Print,
    ToggleEdit,
    EditCrop,
    EditApplyCrop,
    EditCancelCrop,
    EditRotateL,
    EditRotateR,
    EditFlipH,
    EditFlipV,
    EditReset,
    EditSaveAs,
    EditOverwrite,
    ExitEdit,
    PrevPage,
    NextPage,
    CopyText,
    SelectAllText,
    ToggleBookmark,
    OcrCurrent,
    /// 翻译为指定目标语言（BCP-47 语言码，与 translate::Lang::code 一致）
    OcrTranslate(&'static str),
    OcrToggleTranslation,
    OcrToggleOverlay,
    OcrCopyText,
}

/// 右键菜单条目：普通动作、分隔线或带二级菜单的条目
#[derive(Clone)]
enum CtxEntry {
    Separator,
    Action(String, CtxAction),
    Submenu(String, Vec<CtxEntry>),
}

/// 图片轻量编辑会话（裁切 / 旋转 / 翻转，保存后写回文件）
struct EditSession {
    buf: image::RgbaImage,
    preview: Arc<Image>,
    ewidth: u32,
    eheight: u32,
    /// 是否处于裁切选区模式
    crop_mode: bool,
    /// 裁切框：x, y, w, h（原图当前工作像素坐标）
    crop: [f32; 4],
    drag: Option<CropDrag>,
    dirty: bool,
}

impl EditSession {
    fn new(buf: image::RgbaImage) -> Self {
        let preview = viewer::encode_png(&buf);
        let (ewidth, eheight) = (buf.width(), buf.height());
        Self {
            buf,
            preview,
            ewidth,
            eheight,
            crop_mode: false,
            crop: [0.0, 0.0, ewidth as f32, eheight as f32],
            drag: None,
            dirty: false,
        }
    }

    /// 工作像素改变后刷新预览和尺寸，裁切框重置为整张图
    fn refresh(&mut self) {
        self.ewidth = self.buf.width();
        self.eheight = self.buf.height();
        self.preview = viewer::encode_png(&self.buf);
        self.crop = [0.0, 0.0, self.ewidth as f32, self.eheight as f32];
        self.drag = None;
    }
}

/// 相邻图片的后台预加载状态：
/// 先把相邻图片的压缩数据读进内存（Loading），完成后在下一帧用 GPUI 启动解码（started），
/// 切换过去时解码结果已经在资产缓存里，不必再等一次大图解码。
struct Prefetch {
    id: u64,
    slot: usize,
    tab_uid: u64,
    path: PathBuf,
    delta: isize,
    state: PrefetchState,
}

enum PrefetchState {
    Loading,
    Ready {
        loaded: viewer::Loaded,
        stats: Option<viewer::Stats>,
        anim: Option<viewer::Anim>,
        started: bool,
    },
}

impl Prefetch {
    fn image(&self) -> Option<&Arc<Image>> {
        match &self.state {
            PrefetchState::Loading => None,
            PrefetchState::Ready { loaded, .. } => Some(&loaded.image),
        }
    }
}

/// 分栏视图的一侧
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SplitSide {
    Left,
    Right,
}

impl SplitSide {
    fn other(self) -> Self {
        match self {
            SplitSide::Left => SplitSide::Right,
            SplitSide::Right => SplitSide::Left,
        }
    }
}

/// 设置中心里「软件更新」区域的状态
#[derive(Clone)]
enum UpdateUi {
    Idle,
    Checking,
    UpToDate,
    Available(crate::update::UpdateInfo),
    Downloading {
        info: crate::update::UpdateInfo,
        downloaded: u64,
        total: u64,
    },
    Ready {
        info: crate::update::UpdateInfo,
        path: PathBuf,
    },
    Installing,
    Failed {
        msg: String,
        info: Option<crate::update::UpdateInfo>,
    },
}

impl UpdateUi {
    fn has_badge(&self) -> bool {
        matches!(
            self,
            UpdateUi::Available(_)
                | UpdateUi::Downloading { .. }
                | UpdateUi::Ready { .. }
                | UpdateUi::Failed { info: Some(_), .. }
        )
    }

    fn version(&self) -> Option<&str> {
        match self {
            UpdateUi::Available(info)
            | UpdateUi::Downloading { info, .. }
            | UpdateUi::Ready { info, .. }
            | UpdateUi::Failed { info: Some(info), .. } => Some(&info.version),
            _ => None,
        }
    }
}

#[derive(Default)]
struct DownloadShared {
    downloaded: u64,
    total: u64,
    done: Option<Result<PathBuf, String>>,
}

/// OCR 识别面板的状态
#[derive(Clone)]
enum OcrUi {
    Idle,
    Running {
        label: String,
    },
    Done {
        label: String,
        text: String,
        lines: Vec<crate::ocr::OcrLine>,
        line_count: usize,
        elapsed_ms: u128,
        model: String,
        tab_uid: u64,
        path: Option<PathBuf>,
        /// OCR 时的 PDF 页号（图片为 None）
        page: Option<usize>,
        rot: u16,
        /// 翻译结果（与 lines 一一对应）
        translation: Option<Vec<String>>,
        translated_target: Option<String>,
    },
    Failed {
        label: String,
        msg: String,
    },
}

impl OcrUi {
    fn is_running(&self) -> bool {
        matches!(self, OcrUi::Running { .. })
    }
}

enum OcrJob {
    Pdf {
        state: Arc<crate::pdf::PdfDocState>,
        page: usize,
        rot: u16,
    },
    Image {
        path: PathBuf,
        rot: u16,
    },
}

fn ocr_model_btn_ids(
    id: &str,
) -> (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
) {
    if id == "ppocrv6-tiny" {
        (
            "ocr-dl-tiny",
            "ocr-use-tiny",
            "ocr-del-tiny",
            "ocr-cancel-tiny",
            "ocr-retry-tiny",
        )
    } else {
        (
            "ocr-dl-small",
            "ocr-use-small",
            "ocr-del-small",
            "ocr-cancel-small",
            "ocr-retry-small",
        )
    }
}

fn rotate_rgba_clockwise(img: image::RgbaImage, rot: u16) -> image::RgbaImage {
    match ((rot % 360) / 90 * 90) as u16 {
        90 => image::imageops::rotate90(&img),
        180 => image::imageops::rotate180(&img),
        270 => image::imageops::rotate270(&img),
        _ => img,
    }
}

/// 覆盖渲染的一行：OCR 框归一化坐标 + 原文/译文 + 采样配色
#[derive(Clone)]
struct OcrOverlayLine {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    /// 字号（em 高度占整页高度的比例），0 表示未知，按框高估算
    em: f32,
    ocr: String,
    translated: Option<String>,
    /// 来自 PDF 文本层（位置与字号精确，不该再按估算压小）
    exact: bool,
    bg: [u8; 3],
    fg: [u8; 3],
}

#[derive(Clone)]
struct OcrOverlaySnap {
    tab_uid: u64,
    path: Option<PathBuf>,
    page: Option<usize>,
    rot: u16,
    lines: Vec<OcrOverlayLine>,
    show_translated: bool,
}

/// 原生 PDF 自带文本层时直接用它生成覆盖数据：文字位置与字号都来自 PDF 本身，
/// 比 OCR 推理精确得多；只有扫描件（无文本层）才需要跑模型。
fn pdf_text_layer_result(
    state: &crate::pdf::PdfDocState,
    page: usize,
    rgb: &[u8],
    w: u32,
    h: u32,
) -> Option<crate::ocr::OcrResult> {
    let runs = state.text_runs(page);
    let total_chars: usize = runs.iter().map(|r| r.text.chars().count()).sum();
    if runs.len() < 3 || total_chars < 24 {
        return None;
    }
    let mut boxes: Vec<[f32; 4]> = runs.iter().map(|r| r.rect).collect();
    let ems: Vec<f32> = runs.iter().map(|r| r.em).collect();
    crate::ocr::snap_boxes_to_ink(rgb, w, h, &mut boxes, &ems);
    crate::ocr::absorb_left_ticks(rgb, w, h, &mut boxes, &ems);
    let colors = crate::ocr::sample_colors_for_boxes(rgb, w, h, &boxes);
    let mut lines = Vec::with_capacity(runs.len());
    for ((r, b), (bg, fg)) in runs.iter().zip(boxes).zip(colors) {
        lines.push(crate::ocr::OcrLine {
            text: r.text.clone(),
            score: 1.0,
            x0: b[0],
            y0: b[1],
            x1: b[2],
            y1: b[3],
            em: r.em,
            bg,
            fg,
        });
    }
    let text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Some(crate::ocr::OcrResult {
        lines,
        text,
        elapsed_ms: 0,
        model_name: "PDF 文本层".to_string(),
    })
}

fn build_ocr_overlay(
    tab_uid: u64,
    path: Option<&Path>,
    page: Option<usize>,
    rot: u16,
    lines: &[crate::ocr::OcrLine],
    translation: Option<&[String]>,
    show_translated: bool,
) -> OcrOverlaySnap {
    let lines = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.x1 > l.x0 && l.y1 > l.y0 && !l.text.trim().is_empty())
        .map(|(i, l)| OcrOverlayLine {
            x0: l.x0,
            y0: l.y0,
            x1: l.x1,
            y1: l.y1,
            em: l.em,
            ocr: l.text.clone(),
            translated: translation.and_then(|t| t.get(i)).cloned(),
            exact: l.score >= 0.999,
            bg: l.bg,
            fg: l.fg,
        })
        .collect();
    OcrOverlaySnap {
        tab_uid,
        path: path.map(Path::to_path_buf),
        page,
        rot,
        lines,
        show_translated,
    }
}

fn rgb_from_triplet(c: [u8; 3]) -> gpui::Rgba {
    rgb(((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32)
}

fn ocr_line_display_text<'a>(l: &'a OcrOverlayLine, show_translated: bool) -> &'a str {
    if show_translated {
        // 段落后续行在段落合并翻译时存储为空串，表示文字已并入段落首行，这里不能回退成原文
        match l.translated.as_deref() {
            Some(s) if !s.trim().is_empty() => s,
            Some(_) => "",
            None => &l.ocr,
        }
    } else {
        &l.ocr
    }
}

/// OCR 覆盖层里的一个字（用于鼠标正常拖选复制），框按等宽近似分布在行框内
#[derive(Clone)]
struct OcrSelChar {
    ch: char,
    rect: [f32; 4],
    line: usize,
}

fn ocr_sel_chars(snap: &OcrOverlaySnap) -> Vec<OcrSelChar> {
    let mut out = Vec::new();
    for (li, l) in snap.lines.iter().enumerate() {
        let text = ocr_line_display_text(l, snap.show_translated);
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            continue;
        }
        let w = (l.x1 - l.x0).max(1e-4);
        let weights: Vec<f32> = chars.iter().map(|c| char_weight(*c)).collect();
        let total: f32 = weights.iter().sum::<f32>().max(0.05);
        let mut acc = 0.0f32;
        for (ch, cw) in chars.into_iter().zip(weights) {
            let x0 = l.x0 + w * acc / total;
            acc += cw;
            let x1 = l.x0 + w * acc / total;
            out.push(OcrSelChar {
                ch,
                rect: [x0, l.y0, x1, l.y1],
                line: li,
            });
        }
    }
    out
}

fn ocr_char_at_norm(ov: &OcrOverlaySnap, nx: f32, ny: f32, allow_far: bool) -> Option<usize> {
    let mut best_line: Option<usize> = None;
    let mut best_d = f32::MAX;
    for (li, l) in ov.lines.iter().enumerate() {
        let inside = nx >= l.x0 && nx <= l.x1 && ny >= l.y0 && ny <= l.y1;
        if inside {
            best_line = Some(li);
            break;
        }
        if allow_far {
            let dx = if nx < l.x0 {
                l.x0 - nx
            } else if nx > l.x1 {
                nx - l.x1
            } else {
                0.0
            };
            let dy = if ny < l.y0 {
                l.y0 - ny
            } else if ny > l.y1 {
                ny - l.y1
            } else {
                0.0
            };
            let d = dx * dx + dy * dy;
            if d < best_d {
                best_d = d;
                best_line = Some(li);
            }
        }
    }
    let li = best_line?;
    let l = &ov.lines[li];
    let text = ocr_line_display_text(l, ov.show_translated);
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let rel = ((nx - l.x0) / (l.x1 - l.x0).max(1e-4)).clamp(0.0, 0.9999);
    // 与 ocr_sel_chars 相同的按字宽权重分配，保证点击位置和选中字符一致
    let total: f32 = chars.iter().map(|c| char_weight(*c)).sum::<f32>().max(0.05);
    let target = rel * total;
    let mut acc = 0.0f32;
    let mut j = chars.len() - 1;
    for (i, c) in chars.iter().enumerate() {
        acc += char_weight(*c);
        if target < acc {
            j = i;
            break;
        }
    }
    let offset: usize = ov.lines[..li]
        .iter()
        .map(|l| ocr_line_display_text(l, ov.show_translated).chars().count())
        .sum();
    Some(offset + j)
}

fn ocr_selection_rects(snap: &OcrOverlaySnap, sel: &PdfSelection) -> Vec<[f32; 4]> {
    let a = sel.anchor.idx.min(sel.focus.idx);
    let b = sel.anchor.idx.max(sel.focus.idx);
    let chars = ocr_sel_chars(snap);
    let mut out = Vec::new();
    let mut cur: Option<(usize, [f32; 4])> = None;
    for c in chars.iter().skip(a).take(b.saturating_sub(a) + 1) {
        if let Some((line, r)) = cur {
            if c.line == line && c.rect[0] <= r[2] + 0.004 && c.rect[0] >= r[0] - 0.004 {
                cur = Some((
                    line,
                    [r[0].min(c.rect[0]), r[1].min(c.rect[1]), r[2].max(c.rect[2]), r[3].max(c.rect[3])],
                ));
                continue;
            }
            out.push(r);
        }
        cur = Some((c.line, c.rect));
    }
    if let Some((_, r)) = cur {
        out.push(r);
    }
    out
}

fn ocr_highlight_children(rects: &[[f32; 4]], page_w: f32, page_h: f32) -> Vec<Div> {
    rects
        .iter()
        .map(|r| {
            div()
                .absolute()
                .left(px(r[0] * page_w))
                .top(px(r[1] * page_h))
                .w(px(((r[2] - r[0]) * page_w).max(1.0)))
                .h(px(((r[3] - r[1]) * page_h).max(1.0)))
                .bg(gpui::rgba(0x3b82f655))
        })
        .collect()
}

fn char_weight(c: char) -> f32 {
    if c.is_ascii() {
        if c == ' ' {
            0.30
        } else if matches!(c, '.' | ',' | ':' | ';' | '\'' | '!' | '|') {
            0.30
        } else if c.is_ascii_punctuation() {
            0.40
        } else if c.is_ascii_digit() {
            // 数字在多数正文/等宽字体里是半角宽，按 0.56 估会把页码这类行压小一号
            0.50
        } else {
            0.54
        }
    } else {
        1.0
    }
}

fn text_weight(s: &str) -> f32 {
    s.chars().map(char_weight).sum::<f32>().max(0.5)
}

/// 译文多行行高系数（相对字号）。必须 >= 1.25，否则固定行高的行盒会把字形上沿裁掉。
const TRANSLATE_LH: f32 = 1.32;

/// 按字宽估算把文本折成多行：拉丁词尽量整词换行，CJK 字符可任意断行，
/// 超长单词（网址、代码标识符）按字符硬断。
/// 返回（行列表，是否发生了单词内部硬断行）
fn wrap_text_rows(text: &str, max_w: f32, font: f32) -> (Vec<String>, bool) {
    let max_units = (max_w / (font * 1.03)).max(0.5);
    let mut midword = false;
    // 先切成不可拆的单元：换行符、空白、单个 CJK 字符、连续 ASCII 单词
    let mut units: Vec<String> = Vec::new();
    let mut word = String::new();
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            if !word.is_empty() {
                units.push(std::mem::take(&mut word));
            }
            if ch == '\n' {
                units.push("\n".to_string());
            }
        } else if ch == ' ' || ch == '\t' || ch == '\u{3000}' {
            if ch == '\u{3000}' {
                // 全角空格视作可断行位置，直接丢弃
                if !word.is_empty() {
                    units.push(std::mem::take(&mut word));
                }
                units.push(" ".to_string());
                continue;
            }
            if !word.is_empty() {
                units.push(std::mem::take(&mut word));
            }
            units.push(" ".to_string());
        } else if !ch.is_ascii() {
            if !word.is_empty() {
                units.push(std::mem::take(&mut word));
            }
            units.push(ch.to_string());
        } else {
            word.push(ch);
        }
    }
    if !word.is_empty() {
        units.push(word);
    }
    let mut rows: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0.0f32;
    for u in units {
        if u == "\n" {
            rows.push(cur.trim_end().to_string());
            cur.clear();
            cur_w = 0.0;
            continue;
        }
        if u == " " {
            if cur.is_empty() {
                continue;
            }
            cur.push(' ');
            cur_w += 0.30;
            continue;
        }
        let uw: f32 = u.chars().map(char_weight).sum();
        if cur_w + uw > max_units && !cur.trim().is_empty() {
            rows.push(cur.trim_end().to_string());
            cur.clear();
            cur_w = 0.0;
        }
        if uw > max_units {
            let multi_char = u.chars().count() > 1;
            let mut pieces = 0usize;
            for c in u.chars() {
                let cw = char_weight(c);
                if cur_w + cw > max_units && !cur.is_empty() {
                    rows.push(std::mem::take(&mut cur));
                    cur_w = 0.0;
                    pieces += 1;
                }
                cur.push(c);
                cur_w += cw;
            }
            if multi_char && pieces > 0 {
                midword = true;
            }
        } else {
            cur.push_str(&u);
            cur_w += uw;
        }
    }
    if !cur.trim().is_empty() || rows.is_empty() {
        rows.push(cur.trim_end().to_string());
    }
    (rows, midword)
}

/// 判断段落归属用的纯几何信息（不依赖 OCR / 覆盖层具体类型，两处可共用同一套分组规则）
struct ParaItem<'a> {
    idx: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    em: f32,
    text: &'a str,
    fg: [u8; 3],
    bg: [u8; 3],
}

fn para_color_close(a: [u8; 3], b: [u8; 3], tol: i16) -> bool {
    (a[0] as i16 - b[0] as i16).abs() <= tol
        && (a[1] as i16 - b[1] as i16).abs() <= tol
        && (a[2] as i16 - b[2] as i16).abs() <= tol
}

fn para_ends_sentence(s: &str) -> bool {
    let t = s.trim_end();
    let t = t.trim_end_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '”' | '’' | '」' | '』' | '）' | ')' | ']' | '】'
        )
    });
    t.chars()
        .last()
        .map_or(false, |c| matches!(c, '。' | '．' | '.' | '!' | '?' | '！' | '？' | '…' | '：' | ':' | '；' | ';'))
}

/// 与当前行处于同一栏（左边线、字号、颜色都接近）的最右边界
fn para_column_right(items: &[ParaItem], p: &ParaItem, pem: f32) -> f32 {
    let mut right = p.x1;
    for o in items {
        if (o.x0 - p.x0).abs() <= pem * 1.2
            && (o.em - p.em).abs() <= pem * 0.25
            && para_color_close(o.fg, p.fg, 48)
        {
            right = right.max(o.x1);
        }
    }
    right
}

fn para_continues(p: &ParaItem, n: &ParaItem, items: &[ParaItem]) -> bool {
    let pem = if p.em > 0.0 { p.em } else { (p.y1 - p.y0) / 0.78 };
    let nem = if n.em > 0.0 { n.em } else { (n.y1 - n.y0) / 0.78 };
    if pem <= 0.0 || nem <= 0.0 || !(0.8..=1.25).contains(&(nem / pem)) {
        return false;
    }
    if !para_color_close(p.bg, n.bg, 40) {
        // 前景色不强行要求一致：同一段里可能夹着蓝色超链接、加粗词等异色文字
        return false;
    }
    if n.y0 <= p.y0 {
        return false;
    }
    let pitch = n.y0 - p.y0;
    if !(pem * 0.9..=pem * 2.05).contains(&pitch) {
        return false;
    }
    let gap = n.y0 - p.y1;
    if gap < -pem * 0.35 || gap > pem * 0.95 {
        return false;
    }
    if (n.x0 - p.x0).abs() > pem * 0.6 {
        return false;
    }
    let overlap = n.x1.min(p.x1) - n.x0.max(p.x0);
    let min_w = (n.x1 - n.x0).min(p.x1 - p.x0);
    if overlap < min_w * 0.6 {
        return false;
    }
    // 上一行必须一直排到本栏右边界，才说明它是被折行的段落行而不是目录/列表里的一条短条目
    let col_right = para_column_right(items, p, pem);
    let short_tol = (pem * 2.2).max(0.02);
    if p.x1 < col_right - short_tol {
        return false;
    }
    // 若下一行本身也是短行（段落末行），它应当以句末标点结尾；
    // 目录条目、标题这类没有句末标点的短行不会被误并进段落
    if n.x1 < col_right - short_tol && !para_ends_sentence(n.text) {
        return false;
    }
    true
}

/// 把同一段落的连续行归为一组，返回每组在 items 中的下标列表（含单行成组）。
/// 分组规则：同一栏、字号颜色一致、行距正常、上一行占满栏宽、下一行是长行或以句末标点收尾。
fn group_ocr_paragraphs(items: &[ParaItem]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| {
        items[a]
            .y0
            .partial_cmp(&items[b].y0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                items[a]
                    .x0
                    .partial_cmp(&items[b].x0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for pos in order {
        let mut best: Option<(usize, f32)> = None;
        for (gi, g) in groups.iter().enumerate() {
            let prev = *g.last().unwrap();
            if para_continues(&items[prev], &items[pos], items) {
                let dy = items[pos].y0 - items[prev].y0;
                if best.map_or(true, |(_, d)| dy < d) {
                    best = Some((gi, dy));
                }
            }
        }
        match best {
            Some((gi, _)) => groups[gi].push(pos),
            None => groups.push(vec![pos]),
        }
    }
    groups
}

/// 把同一段落的各行文字拼回一段：英文断行补空格、行尾连字符断词直接续接、CJK 之间不补空格
fn join_para_lines(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.push_str(t);
            continue;
        }
        let last = out.chars().last().unwrap();
        let first = t.chars().next().unwrap();
        if last == '-'
            && out
                .chars()
                .rev()
                .nth(1)
                .map_or(false, |c| c.is_alphabetic())
            && first.is_alphabetic()
        {
            out.pop();
            out.push_str(t);
        } else if last.is_ascii() && !last.is_whitespace() && first.is_ascii() && !first.is_whitespace() {
            out.push(' ');
            out.push_str(t);
        } else {
            out.push_str(t);
        }
    }
    out
}

/// 把按段落翻译得到的结果摊回逐行数组：段落首行存整段译文，后续行存空串占位（表示已并入首行）
fn map_group_translations(
    groups: &[Vec<usize>],
    total_lines: usize,
    group_results: &[String],
) -> Vec<String> {
    let mut out = vec![String::new(); total_lines];
    for (gi, g) in groups.iter().enumerate() {
        let Some(&anchor) = g.first() else { continue };
        if anchor >= out.len() {
            continue;
        }
        out[anchor] = group_results.get(gi).cloned().unwrap_or_default();
        for &mi in &g[1..] {
            if mi < out.len() {
                out[mi] = String::new();
            }
        }
    }
    out
}

/// 生成覆盖在页面/图片上的 OCR（或译文）文本层，坐标按页面显示尺寸换算。
fn ocr_overlay_children(snap: &OcrOverlaySnap, page_w: f32, page_h: f32) -> Vec<Div> {
    let mut backgrounds = Vec::with_capacity(snap.lines.len());
    let mut texts = Vec::with_capacity(snap.lines.len());
    if page_w <= 1.0 || page_h <= 1.0 {
        return backgrounds;
    }
    // 译文视图按段落整体重排：先把同一段落的连续行分好组，段落只在首行位置渲染一整块文字，
    // 后续行的原文字被各自的背景块盖掉，不再各缩各的字号
    let para_groups: Vec<Vec<usize>> = if snap.show_translated {
        let items: Vec<ParaItem> = snap
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.x1 > l.x0 && l.y1 > l.y0 && !l.ocr.trim().is_empty())
            .map(|(i, l)| ParaItem {
                idx: i,
                x0: l.x0,
                y0: l.y0,
                x1: l.x1,
                y1: l.y1,
                em: l.em,
                text: &l.ocr,
                fg: l.fg,
                bg: l.bg,
            })
            .collect();
        group_ocr_paragraphs(&items)
            .into_iter()
            .map(|g| g.into_iter().map(|pos| items[pos].idx).collect())
            .collect()
    } else {
        Vec::new()
    };
    // 每行在段落里的角色：(组号, 组内位置, 组大小)，不在多行段落里时组号为 usize::MAX
    let mut para_role: Vec<(usize, usize, usize)> = vec![(usize::MAX, 0, 0); snap.lines.len()];
    for (gi, g) in para_groups.iter().enumerate() {
        if g.len() < 2 {
            continue;
        }
        for (pos, &li) in g.iter().enumerate() {
            para_role[li] = (gi, pos, g.len());
        }
    }
    for (idx, l) in snap.lines.iter().enumerate() {
        let hidden_cont = snap.show_translated
            && para_role[idx].0 != usize::MAX
            && para_role[idx].1 > 0;
        let text = ocr_line_display_text(l, snap.show_translated);
        if text.trim().is_empty() && !hidden_cont {
            continue;
        }
        // 当前显示的是译文（而不是原文 / 翻译失败回退的原文）
        let translated_view = snap.show_translated
            && matches!(l.translated.as_deref(), Some(t) if !t.trim().is_empty() && t != l.ocr);
        let x = l.x0 * page_w;
        let y = l.y0 * page_h;
        let w = ((l.x1 - l.x0) * page_w).max(1.0);
        let h = ((l.y1 - l.y0) * page_h).max(1.0);
        // 译文通常比原文长：在不碰到同行右侧下一段文字的前提下，允许文字向右借用空白，
        // 背景仍只覆盖原文字框，避免把图片/条纹背景涂出一大块。
        let mut right_limit = 1.0f32;
        let my_h = (l.y1 - l.y0).max(1e-4);
        for (j, o) in snap.lines.iter().enumerate() {
            if j == idx || o.x0 <= l.x1 - 0.004 {
                continue;
            }
            let overlap = o.y1.min(l.y1) - o.y0.max(l.y0);
            let min_h = my_h.min(o.y1 - o.y0);
            if overlap > min_h * 0.35 && o.x0 < right_limit {
                right_limit = o.x0 - 0.004;
            }
        }
        let orig_norm_w = (l.x1 - l.x0).max(1e-4);
        let avail_norm = (right_limit - l.x0)
            .max(orig_norm_w)
            .min(orig_norm_w * 2.6)
            .min(1.0 - l.x0);
        let text_w = (avail_norm * page_w).max(w);
        // 字号优先用 OCR 端量出来的 em（墨迹高度/PDF 文本层字号反推），拿不到再按框高估
        let em_px = if l.em > 0.0 { l.em * page_h } else { h / 0.78 };
        let fit_w = (text_w * 0.985) / (text_weight(text) * 1.03);
        // 译文字号可能比原文小：用原文字宽反推的上限兜底，避免 OCR 框把多行合成一行时字号过大
        let orig_fit = (w * 0.995) / (text_weight(&l.ocr).max(1.0) * 1.03);
        // PDF 自带文本层时字号是确定的（score 记 1.0），不该被字宽估算压小：
        // 估算偏保守会让覆盖字比原文小一号，看起来就是「字发虚、糊成一片」。
        // 译文视图不再为了塞进一行而把字号压到极小，放不下时走下面的自动换行。
        let base_font = if l.exact {
            em_px.min(orig_fit * 1.3).clamp(4.0, 96.0)
        } else if translated_view {
            em_px.min(orig_fit * 1.02).clamp(4.0, 96.0)
        } else {
            em_px.min(fit_w).min(orig_fit * 1.02).clamp(4.0, 96.0)
        };
        // 译文超出可用宽度时自动换行：折成多行后必要时缩小字号，
        // 让整块译文落在「本行顶部 → 下方最近文字框顶部」的纵向空间内，避免溢出页面或被下一行压住。
        let mut wrapped: Option<(Vec<String>, f32)> = None;
        if translated_view && text_weight(text) * base_font * 1.03 > text_w * 1.02 {
            let max_w = (text_w * 0.985).max(w);
            let wrap_right_norm = l.x0 + (text_w / page_w).max(orig_norm_w);
            let mut slot_bottom = 1.0 - 0.012;
            for (j, o) in snap.lines.iter().enumerate() {
                if j == idx || o.y0 < l.y1 - 0.002 {
                    continue;
                }
                let ox = o.x1.min(wrap_right_norm) - o.x0.max(l.x0);
                if ox > 0.002 && o.y0 < slot_bottom {
                    slot_bottom = o.y0;
                }
            }
            let avail_h = ((slot_bottom - l.y0) * page_h).max(h);
            let min_font = (base_font * 0.45).max(4.0);
            let mut f = ((base_font * 2.0).round() / 2.0).max(min_font);
            let (mut rows, mut midword) = wrap_text_rows(text, max_w, f);
            while f > min_font {
                let over_h = (rows.len() as f32) * f * TRANSLATE_LH > avail_h + 0.5;
                // 单个单词被硬拆开很难看（例如窄标题 "Introduc/tion"）：优先缩字号让整词放下一行，
                // 但最多缩到原字号的 70%，遇到长网址/代码标识符仍允许硬断。
                let word_bad = midword && f > base_font * 0.70;
                if !over_h && !word_bad {
                    break;
                }
                f = (f - 0.5).max(min_font);
                let r = wrap_text_rows(text, max_w, f);
                rows = r.0;
                midword = r.1;
            }
            if rows.len() > 1 || f < base_font - 0.01 {
                wrapped = Some((rows, f));
            }
        }
        // 字号与基线对齐到 0.5px，减少小字号下的次像素模糊
        let font = (base_font * 2.0).round() / 2.0;
        let line_h = font * 1.08;
        let text_top = ((h - line_h) * 0.5).max(0.0);
        let tx = x.round();
        let ty = (y + text_top).round();
        // 覆盖块按字号外扩一点：页面上文字的实际落点和文本层坐标会差零点几个百分点
        // （GPUI 贴图和覆盖层各自取整），字头顶端就会露出几像素残影。
        // 外扩到「不压到上一行墨迹」为止：先按 0.32em 取，再被相邻行卡住。
        let em_norm = (l.y1 - l.y0).max(1e-4);
        let mut prev_bottom: Option<f32> = None;
        let mut next_top: Option<f32> = None;
        for (j, o) in snap.lines.iter().enumerate() {
            if j == idx {
                continue;
            }
            let ox = o.x1.min(l.x1) - o.x0.max(l.x0);
            if ox <= 0.0 {
                continue;
            }
            if o.y1 <= l.y0 + 0.002 {
                prev_bottom = Some(prev_bottom.map_or(o.y1, |v: f32| v.max(o.y1)));
            } else if o.y0 >= l.y1 - 0.002 {
                next_top = Some(next_top.map_or(o.y0, |v: f32| v.min(o.y0)));
            }
        }
        let gap_up = prev_bottom.map_or(f32::INFINITY, |pb| (l.y0 - pb).max(0.0));
        let gap_dn = next_top.map_or(f32::INFINITY, |nt| (nt - l.y1).max(0.0));
        let pad_top_norm = (em_norm * 0.30).min(gap_up * 0.55).max(0.0);
        let pad_bot_norm = (em_norm * 0.10).min(gap_dn * 0.45).max(0.0);
        let pad_top = pad_top_norm * page_h;
        let pad_bot = pad_bot_norm * page_h;
        // 左右各外扩一点：目录页码前的引线、行尾标点常常紧贴文本框边缘，
        // 只盖住框内内容会留下半个点的残迹。
        let pad_x = (em_px * 0.22).max(2.0);
        // 背景与文字分两层输出：相邻文字框的外扩背景可能互相覆盖，必须先铺完所有背景，
        // 再统一把文字画在最上层，避免下一行的背景块压住上一行文字的下沿。
        backgrounds.push(
            div()
                .absolute()
                .left(px(x - pad_x))
                .top(px(y - pad_top))
                .w(px(w + pad_x * 2.0))
                .h(px(h + pad_top + pad_bot))
                .bg(rgb_from_triplet(l.bg)),
        );
        if hidden_cont {
            // 段落后续行：原文已被上面的背景盖掉，译文整段画在首行位置
            continue;
        }
        if snap.show_translated && para_role[idx].0 != usize::MAX && para_role[idx].1 == 0 {
            // 段落首行：把整段译文作为一块重排，使用首行字号，可用宽度为整栏、可用高度到下方最近元素
            let members = &para_groups[para_role[idx].0];
            let mut px0 = l.x0;
            let mut py0 = l.y0;
            let mut px1 = l.x1;
            for &mi in members {
                let m = &snap.lines[mi];
                px0 = px0.min(m.x0);
                py0 = py0.min(m.y0);
                px1 = px1.max(m.x1);
            }
            let para_x = px0 * page_w;
            let para_y = py0 * page_h;
            let para_w = ((px1 - px0) * page_w).max(1.0);
            let mut slot_bottom = 1.0 - 0.008;
            for (j, o) in snap.lines.iter().enumerate() {
                if members.contains(&j) {
                    continue;
                }
                if o.y0 < py0 + 0.001 {
                    continue;
                }
                let ox = o.x1.min(px1) - o.x0.max(px0);
                if ox > 0.002 && o.y0 < slot_bottom {
                    slot_bottom = o.y0;
                }
            }
            let avail_h = ((slot_bottom - py0) * page_h).max(h);
            let min_font = (base_font * 0.45).max(4.0);
            let mut f = ((base_font * 2.0).round() / 2.0).max(min_font);
            let max_w = (para_w * 0.985).max(w);
            let (mut rows, mut midword) = wrap_text_rows(text, max_w, f);
            while f > min_font {
                let over_h = (rows.len() as f32) * f * TRANSLATE_LH > avail_h + 0.5;
                let word_bad = midword && f > base_font * 0.70;
                if !over_h && !word_bad {
                    break;
                }
                f = (f - 0.5).max(min_font);
                let r = wrap_text_rows(text, max_w, f);
                rows = r.0;
                midword = r.1;
            }
            let lh = f * TRANSLATE_LH;
            let txp = para_x.round();
            for (r, row) in rows.into_iter().enumerate() {
                texts.push(
                    div()
                        .absolute()
                        .left(px(txp))
                        .top(px((para_y + r as f32 * lh).round()))
                        .w(px(para_w))
                        .h(px(lh))
                        .whitespace_nowrap()
                        .text_size(px(f))
                        .line_height(px(lh))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb_from_triplet(l.fg))
                        .child(row),
                );
            }
            continue;
        }
        if let Some((rows, f)) = wrapped {
            // 多行译文：逐行绝对定位，行距按缩小后的字号计算，整块在原始行框附近居中
            let lh = f * TRANSLATE_LH;
            let block_h = rows.len() as f32 * lh;
            let start_y = y + ((h - block_h) * 0.5).max(0.0);
            for (r, row) in rows.into_iter().enumerate() {
                texts.push(
                    div()
                        .absolute()
                        .left(px(tx))
                        .top(px((start_y + r as f32 * lh).round()))
                        .w(px(text_w))
                        .h(px(lh))
                        .whitespace_nowrap()
                        .text_size(px(f))
                        .line_height(px(lh))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb_from_triplet(l.fg))
                        .child(row),
                );
            }
        } else {
            texts.push(
                div()
                    .absolute()
                    .left(px(tx))
                    .top(px(ty))
                    .w(px(text_w))
                    .h(px(line_h))
                    .whitespace_nowrap()
                    .text_size(px(font))
                    .line_height(px(line_h))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb_from_triplet(l.fg))
                    .child(text.to_string()),
            );
        }
    }
    backgrounds.extend(texts);
    backgrounds
}

/// 设置中心里 OCR 模型插件的下载状态
#[derive(Clone)]
enum OcrModelState {
    Idle,
    Downloading {
        id: &'static str,
        name: &'static str,
        downloaded: u64,
        total: u64,
    },
    Failed {
        id: &'static str,
        name: &'static str,
        msg: String,
    },
}

/// 每个标签页一个全局唯一 id：异步载入回来时用来确认「还是原来那个标签」
static NEXT_TAB_UID: AtomicU64 = AtomicU64::new(1);

/// 一个标签页 / 一份图的状态
struct Tab {
    uid: u64,
    /// 载入代次：每次发起新载入 +1，旧的后台结果回来就对不上、直接丢弃
    load_gen: u64,
    /// 正在后台读取 / 解码
    loading: bool,
    path: Option<PathBuf>,
    loaded: Option<Loaded>,
    error: Option<String>,
    zoom: f32,
    fit: bool,
    pan: Point<Pixels>,
    siblings: Vec<PathBuf>,
    index: usize,
    /// 顺时针旋转角度：0 / 90 / 180 / 270
    rot: u16,
    /// 色彩通道显示方式
    chan: viewer::Channel,
    /// 「旋转 + 通道」处理后的图，键是 (角度, 通道)；每次切换只留当前这一张
    view: Option<(u16, viewer::Channel, Arc<Image>)>,
    /// 正在后台计算的 (角度, 通道)；None 表示没有在算
    view_req: Option<(u16, viewer::Channel)>,
    /// 变换请求代次：每次发起 / 作废都 +1，后台结果回来时代次对不上就丢弃
    view_gen: u64,
    /// 位深 / 通道数 / DPI / 直方图，载入时算一次
    stats: Option<viewer::Stats>,
    /// 动图（GIF）的逐帧数据；静态图是 None
    anim: Option<viewer::Anim>,
    /// 当前播到第几帧
    frame: usize,
    /// 用户手动暂停（只影响自动推进，帧还停在当前这张）
    paused: bool,
    /// 播放代次：换图 / 重启播放时 +1，旧循环看到代次变了就自己退出
    anim_gen: u64,
    /// PDF 文档（打开 PDF 时进入文档模式）
    pdf: Option<Arc<crate::pdf::PdfDocState>>,
    /// PDF 当前页（从 0 开始）
    pdf_page: usize,
    /// PDF 连续滚动：放大后各页纵向堆叠时的滚动偏移（逻辑像素）
    pdf_scroll: f32,
    /// PDF 各页按当前显示尺寸光栅化后的图片（连续滚动 / 翻页共用缓存）
    pdf_pages: Vec<Option<PdfPageRender>>,
    /// pdf_pages 对应的文档 id / 旋转代次（旋转后旧任务作废）
    pdf_pages_doc: u64,
    pdf_pages_gen: u64,
    /// 页面显示缓存渲染批次代次 / 取消标记 / 当前请求（同一批不重复排队）
    pdf_pages_batch_gen: u64,
    pdf_pages_cancel: Option<Arc<AtomicBool>>,
    pdf_pages_req: Option<(u64, u16, Vec<(usize, u32)>)>,
    /// 超高倍缩放时的视口局部重光栅化结果（按页存放，只覆盖当前可见区域）
    pdf_crops: Vec<Option<PdfCropRender>>,
    /// pdf_crops 对应的文档 id / 代次 / 当前批次 key
    pdf_crop_doc: u64,
    pdf_crop_gen: u64,
    pdf_crop_cancel: Option<Arc<AtomicBool>>,
    pdf_crop_keys: Option<Vec<PdfCropKey>>,
    /// PDF 目录缩略图（与 pdf.id 对应，后台渲染后填入）
    thumbs: Vec<Option<Arc<Image>>>,
    /// 当前缩略图对应的文档 id
    thumb_doc: u64,
    /// PDF 每一页的文本层字符（按需后台提取，用于左键选择 / Ctrl+C 复制）
    pdf_text: Vec<Option<Arc<Vec<crate::pdf::TextChar>>>>,
    /// pdf_text 对应的文档 id
    pdf_text_doc: u64,
    /// 正在后台提取文本的页
    pdf_text_pending: HashSet<usize>,
    /// 正在后台渲染的缩略图页
    thumbs_pending: HashSet<usize>,
    /// 用户添加的 PDF 书签页码（从 0 开始）
    pdf_bookmarks: Vec<usize>,
    /// 矢量图（SVG / EPS / 传统 AI）高倍缩放时的可见区域高清重绘
    vec_crop: Option<VecCropRender>,
    vec_crop_key: Option<VecCropKey>,
    vec_crop_gen: u64,
    vec_crop_cancel: Option<Arc<AtomicBool>>,
    /// 大图分块渲染状态（仅超大 JPG / PNG 有值）
    tiled: Option<TiledState>,
    /// 图片编辑会话（图片模式）
    edit: Option<EditSession>,
}

impl Tab {
    fn empty(fit: bool) -> Self {
        Self {
            uid: NEXT_TAB_UID.fetch_add(1, Ordering::Relaxed),
            load_gen: 0,
            loading: false,
            path: None,
            loaded: None,
            error: None,
            zoom: 1.0,
            fit,
            pan: point(px(0.), px(0.)),
            siblings: Vec::new(),
            index: 0,
            rot: 0,
            chan: viewer::Channel::Rgb,
            view: None,
            view_req: None,
            view_gen: 0,
            stats: None,
            anim: None,
            frame: 0,
            paused: false,
            anim_gen: 0,
            pdf: None,
            pdf_page: 0,
            pdf_scroll: 0.0,
            pdf_pages: Vec::new(),
            pdf_pages_doc: 0,
            pdf_pages_gen: 0,
            pdf_pages_batch_gen: 0,
            pdf_pages_cancel: None,
            pdf_pages_req: None,
            pdf_crops: Vec::new(),
            pdf_crop_doc: 0,
            pdf_crop_gen: 0,
            pdf_crop_cancel: None,
            pdf_crop_keys: None,
            thumbs: Vec::new(),
            thumb_doc: 0,
            pdf_text: Vec::new(),
            pdf_text_doc: 0,
            pdf_text_pending: HashSet::new(),
            thumbs_pending: HashSet::new(),
            pdf_bookmarks: Vec::new(),
            vec_crop: None,
            vec_crop_key: None,
            vec_crop_gen: 0,
            vec_crop_cancel: None,
            tiled: None,
            edit: None,
        }
    }

    fn name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "未打开".to_string())
    }

    fn ext(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
    }

    fn dims(&self) -> (f32, f32) {
        self.loaded
            .as_ref()
            .map(|l| (l.width as f32, l.height as f32))
            .unwrap_or((0.0, 0.0))
    }
}

pub struct Velo {
    mode: Mode,
    open_mode: OpenMode,
    default_fit: bool,
    info_open: bool,
    /// 滚轮直接缩放（false = 修饰键 + 滚轮缩放，普通滚轮翻页）
    wheel_zoom: bool,
    zoom_mod: ZoomMod,
    settings_open: bool,
    update_state: UpdateUi,
    auto_update: bool,
    update_gen: u64,
    update_cancel: Option<Arc<AtomicBool>>,
    update_auto_started: bool,
    /// OCR 模型插件与识别面板
    ocr_active: Option<String>,
    ocr_model_state: OcrModelState,
    ocr_model_gen: u64,
    ocr_model_cancel: Option<Arc<AtomicBool>>,
    ocr_ui: OcrUi,
    ocr_gen: u64,
    /// OCR 结果覆盖原文渲染
    ocr_overlay: Option<OcrOverlaySnap>,
    ocr_overlay_on: bool,
    ocr_show_translation: bool,
    /// 翻译目标语言与状态
    ocr_target: String,
    ocr_translating: bool,
    ocr_translate_gen: u64,
    ocr_translate_cancel: Option<Arc<AtomicBool>>,
    /// OCR 覆盖文字的鼠标选择（索引对应覆盖层字符序列）
    ocr_sel: Option<PdfSelection>,
    ocr_selecting: bool,
    tabs: Vec<Tab>,
    active: usize,
    dragging: bool,
    drag_start: Point<Pixels>,
    pan_start: Point<Pixels>,
    /// 标题栏上按下左键的位置；超过阈值才真正开始拖窗口，这样双击不会被拖动吃掉
    tb_press: Option<Point<Pixels>>,
    tb_last_click: Option<(Instant, Point<Pixels>)>,
    /// 标题栏自实现窗口拖动：按下时的窗口左上角与鼠标屏幕坐标
    tb_drag_origin: Option<(i32, i32)>,
    tb_drag_cursor0: Option<(i32, i32)>,
    /// 上一次渲染算出的「适应窗口」比例，滚轮从适应状态起缩时用它做基准
    last_fit_scale: f32,
    /// 当前窗口的 DPI 缩放（用于 PDF 按物理像素重新光栅化）
    dpr: f32,
    /// 缩略图侧栏的滚动句柄：PDF 页面变化时自动滚到对应缩略图
    thumbs_scroll: ScrollHandle,
    /// 上一次自动滚动到的 (文档 id, 页码)
    thumb_auto_page: Option<(u64, usize)>,
    /// PDF 文本选择状态
    pdf_sel: Option<PdfSelection>,
    pdf_selecting: bool,
    /// 右键菜单弹出位置（窗口客户区逻辑坐标）
    context_menu: Option<(f32, f32)>,
    /// 当前展开的二级菜单项下标
    context_submenu: Option<usize>,
    /// 正在拖鸟瞰图里的可视框
    mm_drag: bool,
    mm_last: Point<Pixels>,
    /// 后台直方图任务对应的 (标签 uid, load_gen)，防止同一张图重复排队
    hist_job_key: Option<(u64, u64)>,
    /// 当前标签前后相邻图片的预加载（双向各保留一份，便于来回切换对比）
    prefetches: Vec<Prefetch>,
    /// 预加载任务编号：取消 / 换目标后旧编号不再匹配，后台结果直接丢弃
    prefetch_gen: u64,
    /// 窗口尺寸/位置/最大化状态变化监听
    bounds_sub: Option<gpui::Subscription>,
    focus: FocusHandle,
    did_focus: bool,
    /// 底部/临时提示（打印结果等）
    toast: Option<String>,
    toast_gen: u64,
    /// PDF 左侧栏是否展开
    pdf_sidebar_open: bool,
    /// PDF 左侧栏当前页：目录缩略图 / 书签
    pdf_side_tab: PdfSideTab,
    /// 滚轮翻页（图片 / PDF 通用）的累计量
    wheel_acc: f32,
    /// 上一次渲染时的画布宽高（PDF 连续滚动定位 / 缩放锚点用）
    stage_size: (f32, f32),
    /// 当前 PDF 连续滚动的最小 / 最大滚动偏移
    pdf_min_scroll: f32,
    pdf_max_scroll: f32,
        /// 拖动画布开始时记录的 PDF 滚动偏移
    drag_scroll_start: f32,
    /// PDF 页码手动跳转输入框：Some(已输入的页码数字)
    page_input: Option<String>,
    /// 编辑模式下图片预览在画布中的位置：(x, y, 显示宽, 显示高)，画布局部坐标
    edit_view: Option<(f32, f32, f32, f32)>,
    /// 「覆盖保存」是否已进入二次确认状态
    overwrite_armed: bool,
    /// 顶部搜索框：关键词 / 是否聚焦输入
    search_query: String,
    search_focused: bool,
    /// 关键词已改但还没按 Enter 执行
    search_dirty: bool,
    search_hits: Vec<SearchHit>,
    search_pos: usize,
    search_kind: SearchKind,
    /// 上一次执行搜索的关键词
    search_run_query: String,
    /// 搜索结果对应的标签 uid
    search_for_tab: u64,
    /// 后台搜索代次（结果回来时对不上就丢弃）
    search_gen: u64,
    search_busy: bool,
    /// 自绘标题栏里的应用图标（由 assets/velo.png 编译时内嵌）
    app_icon: Arc<Image>,
    /// 标签栏横向滚动句柄（标签很多时可以滚轮横向滚动）
    tab_scroll: ScrollHandle,
    /// 画布双击检测：上一次按下的时间、位置与标签 uid
    tab_last_click: Option<(Instant, Point<Pixels>, u64)>,
    /// 分栏视图：是否开启、另一侧显示的标签下标、当前聚焦哪一侧、是否锁定同步
    split_on: bool,
    split_other: usize,
    split_focus: SplitSide,
    split_lock: bool,
    /// 分栏左右宽度比例（左侧占可用宽度的比例）
    split_ratio: f32,
    /// 正在拖动中间分割线调整左右宽度
    split_resizing: bool,
    split_resize_start_x: f32,
    split_resize_start_ratio: f32,
    /// 鼠标当前是否悬停在 PDF 文本层上（用于切换文本光标 / 抓手光标）
    pdf_hover_text: bool,
    /// 分栏模式下拖拽时记录拖动侧与另一侧的初始位置（锁定同步用）
    drag_side: Option<SplitSide>,
    pan_start_other: Point<Pixels>,
    drag_scroll_start_other: f32,
}

impl Velo {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::build(cx, None)
    }

    pub fn with_path(path: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::build(cx, Some(path))
    }

    fn build(cx: &mut Context<Self>, path: Option<PathBuf>) -> Self {
        // 上次关窗时的设置
        let prefs = crate::settings::load();
        let mut view = Self {
            mode: if prefs.dark { Mode::Dark } else { Mode::Light },
            open_mode: if prefs.tabs {
                OpenMode::Tabs
            } else {
                OpenMode::Windows
            },
            default_fit: prefs.fit,
            info_open: prefs.info,
            wheel_zoom: prefs.wheel_zoom,
            zoom_mod: prefs.zoom_mod,
            settings_open: false,
            update_state: UpdateUi::Idle,
            auto_update: prefs.auto_update,
            update_gen: 0,
            update_cancel: None,
            update_auto_started: false,
            ocr_active: crate::ocr::active_model(),
            ocr_model_state: OcrModelState::Idle,
            ocr_model_gen: 0,
            ocr_model_cancel: None,
            ocr_ui: OcrUi::Idle,
            ocr_gen: 0,
            ocr_overlay: None,
            ocr_overlay_on: false,
            ocr_show_translation: false,
            ocr_target: "en".to_string(),
            ocr_translating: false,
            ocr_translate_gen: 0,
            ocr_translate_cancel: None,
            ocr_sel: None,
            ocr_selecting: false,
            tabs: vec![Tab::empty(prefs.fit)],
            active: 0,
            dragging: false,
            drag_start: point(px(0.), px(0.)),
            pan_start: point(px(0.), px(0.)),
            tb_press: None,
            tb_last_click: None,
            tb_drag_origin: None,
            tb_drag_cursor0: None,
            last_fit_scale: 1.0,
            dpr: 2.0,
            thumbs_scroll: ScrollHandle::new(),
            thumb_auto_page: None,
            pdf_sel: None,
            pdf_selecting: false,
            context_menu: None,
            context_submenu: None,
            mm_drag: false,
            mm_last: point(px(0.), px(0.)),
            hist_job_key: None,
            prefetches: Vec::new(),
            prefetch_gen: 0,
            bounds_sub: None,
            focus: cx.focus_handle(),
            did_focus: false,
            toast: None,
            toast_gen: 0,
            pdf_sidebar_open: prefs.pdf_sidebar,
            pdf_side_tab: PdfSideTab::Directory,
            wheel_acc: 0.0,
            stage_size: (1.0, 1.0),
            pdf_min_scroll: 0.0,
            pdf_max_scroll: 0.0,
                        drag_scroll_start: 0.0,
            page_input: None,
            edit_view: None,
            overwrite_armed: false,
            search_query: String::new(),
            search_focused: false,
            search_dirty: false,
            search_hits: Vec::new(),
            search_pos: 0,
            search_kind: SearchKind::None,
            search_run_query: String::new(),
            search_for_tab: 0,
            search_gen: 0,
            search_busy: false,
            app_icon: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../assets/velo.png").to_vec(),
            )),
            tab_scroll: ScrollHandle::new(),
            tab_last_click: None,
            split_on: false,
            split_other: 0,
            split_focus: SplitSide::Left,
            split_lock: true,
            split_ratio: 0.5,
            split_resizing: false,
            split_resize_start_x: 0.0,
            split_resize_start_ratio: 0.5,
            pdf_hover_text: false,
            drag_side: None,
            pan_start_other: point(px(0.), px(0.)),
            drag_scroll_start_other: 0.0,
        };
        if let Some(p) = path {
            view.load_into(0, p, cx);
        }
        view
    }

    /// 把当前设置写回磁盘（设置项一变就调）
    fn persist(&self) {
        crate::settings::save(crate::settings::Prefs {
            dark: self.mode == Mode::Dark,
            tabs: self.open_mode == OpenMode::Tabs,
            fit: self.default_fit,
            info: self.info_open,
            wheel_zoom: self.wheel_zoom,
            zoom_mod: self.zoom_mod,
            pdf_sidebar: self.pdf_sidebar_open,
            auto_update: self.auto_update,
        });
    }

    fn cur(&self) -> &Tab {
        &self.tabs[self.active.min(self.tabs.len() - 1)]
    }

    fn cur_mut(&mut self) -> &mut Tab {
        let i = self.active.min(self.tabs.len() - 1);
        &mut self.tabs[i]
    }

    /// 读文件头判断是否为 PDF 容器（PDF 本体、以及保存为「PDF 兼容」的 Adobe AI 文件）
fn file_starts_with_pdf(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 1024];
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let n = f.read(&mut head).unwrap_or(0);
    head[..n].windows(5).any(|w| w == b"%PDF-")
}

    /// 一个标签当前持有的所有 GPUI 图像资源（用于切换 / 关闭时释放已解码贴图占用的内存）
    fn tab_images(tab: &Tab) -> Vec<Arc<Image>> {
        let mut out = Vec::new();
        if let Some(l) = &tab.loaded {
            out.push(l.image.clone());
        }
        if let Some((_, _, im)) = &tab.view {
            out.push(im.clone());
        }
        if let Some(vc) = &tab.vec_crop {
            out.push(vc.image.clone());
        }
        if let Some(a) = &tab.anim {
            out.extend(a.frames.iter().cloned());
        }
        if let Some(e) = &tab.edit {
            out.push(e.preview.clone());
        }
        for im in tab.thumbs.iter().flatten() {
            out.push(im.clone());
        }
        out
    }

    /// 计算释放旧图片时要保留的图片 id：其他标签、应用图标、额外保留（即将显示的预加载图）
    fn keep_image_ids_excluding(&self, exclude_tab: Option<usize>, extra: &[Arc<Image>]) -> HashSet<u64> {
        let mut keep = HashSet::new();
        keep.insert(self.app_icon.id());
        for (i, tab) in self.tabs.iter().enumerate() {
            if Some(i) == exclude_tab {
                continue;
            }
            for im in Self::tab_images(tab) {
                keep.insert(im.id());
            }
        }
        for im in extra {
            keep.insert(im.id());
        }
        keep
    }

    /// 释放不再被任何标签使用的 GPUI 解码贴图缓存（GPUI 的资产缓存不会自动淘汰）
    fn release_images_except(&self, images: Vec<Arc<Image>>, keep: &HashSet<u64>, cx: &mut Context<Self>) {
        let mut seen = HashSet::new();
        for im in images {
            let id = im.id();
            if keep.contains(&id) || !seen.insert(id) {
                continue;
            }
            im.remove_asset(cx);
        }
    }

    /// 移除满足条件的预加载，并释放它们独占的解码缓存
    fn drop_prefetches_where(&mut self, cx: &mut Context<Self>, pred: impl Fn(&Prefetch) -> bool) {
        let taken = std::mem::take(&mut self.prefetches);
        let mut kept = Vec::new();
        let mut dropped_imgs = Vec::new();
        for pf in taken {
            if pred(&pf) {
                if let Some(im) = pf.image().cloned() {
                    dropped_imgs.push(im);
                }
            } else {
                kept.push(pf);
            }
        }
        self.prefetches = kept;
        if dropped_imgs.is_empty() {
            return;
        }
        let extra: Vec<Arc<Image>> = self
            .prefetches
            .iter()
            .filter_map(|pf| pf.image().cloned())
            .collect();
        let keep = self.keep_image_ids_excluding(None, &extra);
        self.release_images_except(dropped_imgs, &keep, cx);
    }

    /// 丢弃全部预加载并释放它们的解码缓存
    fn clear_prefetches(&mut self, cx: &mut Context<Self>) {
        self.prefetch_gen = self.prefetch_gen.wrapping_add(1);
        self.drop_prefetches_where(cx, |_| true);
    }

    /// 为当前标签按方向 delta 预加载相邻图片（只处理常见静态光栅格式，避免把重工程文件也吃进内存）
    fn schedule_prefetch(&mut self, slot: usize, delta: isize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(slot) else {
            return;
        };
        if tab.loading
            || tab.pdf.is_some()
            || tab.edit.is_some()
            || tab.anim.is_some()
            || tab.siblings.len() <= 1
        {
            return;
        }
        let n = tab.siblings.len() as isize;
        let cur_idx = tab.index.min(tab.siblings.len() - 1) as isize;
        let next = (((cur_idx + delta) % n) + n) % n;
        let path = tab.siblings[next as usize].clone();
        if tab.path.as_deref() == Some(path.as_path()) {
            return;
        }
        if self.prefetches.iter().any(|pf| pf.path == path) {
            return;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        // 这些格式的加载主要耗时在 GPUI 解码阶段，预加载收益最大；动图 / 工程 / 矢量 / RAW 不做预加载
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "ico") {
            return;
        }
        // 超大 JPG / PNG 走分块渲染，不预先整图解码（否则会把上亿像素整张展开，反而吃内存）
        if crate::tiled::is_large_candidate(&path) {
            return;
        }
        let file_ok = std::fs::metadata(&path)
            .map(|m| m.is_file() && m.len() <= 200 * 1024 * 1024)
            .unwrap_or(false);
        if !file_ok {
            return;
        }
        let tab_uid = tab.uid;
        self.prefetch_gen = self.prefetch_gen.wrapping_add(1);
        let my_id = self.prefetch_gen;
        self.prefetches.push(Prefetch {
            id: my_id,
            slot,
            tab_uid,
            path: path.clone(),
            delta,
            state: PrefetchState::Loading,
        });
        cx.spawn(async move |this, cx| {
            let p = path.clone();
            let (loaded, stats, anim) = cx
                .background_executor()
                .spawn(async move { viewer::load_with_stats(&p) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.prefetches.iter().any(|pf| pf.id == my_id && pf.path == path) {
                    return;
                }
                match loaded {
                    Ok(l) => {
                        let pixels = l.width as u64 * l.height as u64;
                        if pixels > 130_000_000 {
                            this.drop_prefetches_where(cx, |pf| pf.id == my_id);
                            return;
                        }
                        if let Some(pf) = this.prefetches.iter_mut().find(|pf| pf.id == my_id) {
                            pf.state = PrefetchState::Ready {
                                loaded: l,
                                stats,
                                anim,
                                started: false,
                            };
                        }
                        // 触发一次渲染，在 render 顶部把相邻图交给 GPUI 后台解码
                        cx.notify();
                    }
                    Err(_) => this.drop_prefetches_where(cx, |pf| pf.id == my_id),
                }
            });
        })
        .detach();
    }

    /// 每帧渲染开头维护预加载：当前图解码完成后再启动相邻图（前后各一张）预加载与解码
    fn maintain_prefetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active.min(self.tabs.len().saturating_sub(1));
        let Some(tab) = self.tabs.get(active) else {
            return;
        };
        let tab_uid = tab.uid;
        let nav_ok = tab.pdf.is_none()
            && tab.edit.is_none()
            && tab.anim.is_none()
            && !tab.siblings.is_empty()
            && tab.siblings.get(tab.index) == tab.path.as_ref();
        let loading = tab.loading;
        let cur_img = tab.loaded.as_ref().map(|l| l.image.clone());
        let mut neighbor_paths: Vec<PathBuf> = Vec::new();
        if nav_ok && tab.siblings.len() > 1 {
            let n = tab.siblings.len() as isize;
            let cur_idx = tab.index.min(tab.siblings.len() - 1) as isize;
            for delta in [1isize, -1] {
                let next = (((cur_idx + delta) % n) + n) % n;
                if let Some(p) = tab.siblings.get(next as usize) {
                    if !neighbor_paths.contains(p) {
                        neighbor_paths.push(p.clone());
                    }
                }
            }
        }
        // 检查已有预加载是否仍然对应当前标签 / 仍然指向当前相邻文件
        let stale = self.prefetches.iter().any(|pf| {
            !(pf.slot == active
                && pf.tab_uid == tab_uid
                && neighbor_paths.contains(&pf.path))
        });
        if stale {
            let slot_ids: Vec<u64> = self
                .prefetches
                .iter()
                .filter(|pf| {
                    !(pf.slot == active
                        && pf.tab_uid == tab_uid
                        && neighbor_paths.contains(&pf.path))
                })
                .map(|pf| pf.id)
                .collect();
            self.drop_prefetches_where(cx, |pf| slot_ids.contains(&pf.id));
        }
        // 已经读好的相邻图：把压缩字节交给 GPUI 后台解码并缓存成 RenderImage
        for pf in self.prefetches.iter_mut() {
            if let PrefetchState::Ready { loaded, started, .. } = &mut pf.state {
                if !*started {
                    let _ = loaded.image.clone().get_render_image(window, cx);
                    *started = true;
                }
            }
        }
        if !nav_ok || loading || neighbor_paths.is_empty() {
            return;
        }
        let Some(img) = cur_img else {
            return;
        };
        // 当前图已经解码完成才启动相邻图预加载，避免和当前图抢解码线程 / 内存带宽
        let cur_tiled = self
            .tabs
            .get(active)
            .and_then(|t| t.loaded.as_ref())
            .is_some_and(|l| l.tiled.is_some());
        if !cur_tiled && img.get_render_image(window, cx).is_none() {
            return;
        }
        self.schedule_prefetch(active, 1, cx);
        self.schedule_prefetch(active, -1, cx);
    }

    /// 载入到指定标签：重置状态后把读盘 / 解码 / 统计全丢到后台线程，UI 线程不阻塞
    fn load_into(&mut self, slot: usize, path: PathBuf, cx: &mut Context<Self>) {
        self.page_input = None;
        self.search_focused = false;
        self.context_menu = None;
        self.pdf_sel = None;
        self.pdf_selecting = false;
        self.thumb_auto_page = None;
        self.reset_search_results();
        let reuse_list = {
            let tab = &self.tabs[slot];
            !tab.siblings.is_empty()
                && tab.siblings.iter().any(|p| p == &path)
                && tab.path.as_ref().and_then(|p| p.parent()) == path.parent()
        };
        let list = if reuse_list {
            self.tabs[slot].siblings.clone()
        } else {
            viewer::siblings(&path)
        };
        let index = list.iter().position(|p| p == &path).unwrap_or(0);
        let default_fit = self.default_fit;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        // 命中相邻图预加载就直接复用已读好的数据与已解码的 GPUI 资产；其余方向的预加载一律作废
        let tab_uid = self.tabs[slot].uid;
        let mut prefetched = None;
        let mut discarded_prefetch_imgs: Vec<Arc<Image>> = Vec::new();
        for pf in std::mem::take(&mut self.prefetches) {
            if prefetched.is_none() && pf.slot == slot && pf.tab_uid == tab_uid && pf.path == path {
                if let PrefetchState::Ready { loaded, stats, anim, .. } = pf.state {
                    prefetched = Some((loaded, stats, anim));
                }
            } else if let Some(im) = pf.image().cloned() {
                discarded_prefetch_imgs.push(im);
            }
        }
        let extra_keep: Vec<Arc<Image>> = prefetched
            .as_ref()
            .map(|(loaded, _, _)| loaded.image.clone())
            .into_iter()
            .collect();
        let mut old_images = Self::tab_images(&self.tabs[slot]);
        old_images.extend(discarded_prefetch_imgs);
        let keep_ids = self.keep_image_ids_excluding(Some(slot), &extra_keep);

        // 重置标签状态并领一个载入代次
        let (uid, gen) = {
            let tab = &mut self.tabs[slot];
            tab.siblings = list;
            tab.index = index;
            tab.rot = 0;
            tab.chan = viewer::Channel::Rgb;
            tab.view = None;
            tab.view_req = None;
            tab.view_gen = tab.view_gen.wrapping_add(1);
            tab.stats = None;
            tab.anim = None;
            tab.frame = 0;
            tab.paused = false;
            tab.anim_gen = tab.anim_gen.wrapping_add(1);
            tab.pdf = None;
            tab.pdf_page = 0;
            tab.pdf_scroll = 0.0;
            tab.pdf_pages.clear();
            tab.pdf_pages_doc = 0;
            if let Some(c) = tab.pdf_pages_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            tab.pdf_pages_batch_gen = tab.pdf_pages_batch_gen.wrapping_add(1);
            tab.pdf_pages_req = None;
            if let Some(c) = tab.pdf_crop_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            tab.pdf_crops.clear();
            tab.pdf_crop_doc = 0;
            tab.pdf_crop_gen = tab.pdf_crop_gen.wrapping_add(1);
            tab.pdf_crop_keys = None;
            tab.thumbs.clear();
            tab.thumb_doc = 0;
            tab.thumbs_pending.clear();
            tab.pdf_text.clear();
            tab.pdf_text_doc = 0;
            tab.pdf_text_pending.clear();
            tab.pdf_bookmarks.clear();
            if let Some(c) = tab.vec_crop_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            tab.vec_crop = None;
            tab.vec_crop_key = None;
            tab.vec_crop_gen = tab.vec_crop_gen.wrapping_add(1);
            tab.tiled = None;
            tab.edit = None;
            tab.loaded = None;
            tab.error = None;
            tab.path = Some(path.clone());
            tab.fit = default_fit;
            tab.zoom = 1.0;
            tab.pan = point(px(0.), px(0.));
            tab.loading = true;
            tab.load_gen = tab.load_gen.wrapping_add(1);
            (tab.uid, tab.load_gen)
        };
        cx.notify();

        // 旧图的解码贴图从 GPUI 资产缓存释放，避免连续切换时几十上百 MB 的 RGBA 缓存一直累积
        self.release_images_except(old_images, &keep_ids, cx);

        if let Some((loaded, stats, anim)) = prefetched {
            let tab = &mut self.tabs[slot];
            tab.loading = false;
            tab.tiled = loaded
                .tiled
                .as_ref()
                .map(|s| TiledState::new(s.clone()));
            tab.loaded = Some(loaded);
            tab.stats = stats;
            tab.anim = anim;
            tab.error = None;
            cx.notify();
            if slot == self.active.min(self.tabs.len().saturating_sub(1)) {
                self.kick_anim(cx);
            }
            return;
        }

        // PDF：后台用 pdfium 打开并光栅化第 1 页，完成后进入文档模式
        // PDF 兼容的 Adobe AI 文件本质就是 PDF，一并走文档模式
        let is_pdf_mode = ext == "pdf" || (ext == "ai" && Self::file_starts_with_pdf(&path));
        if is_pdf_mode {
            let dpr = self.dpr.max(1.0);
            let (stage_w, stage_h) = self.stage_size;
            let fit_init = default_fit;
            cx.spawn(async move |this, cx| {
                let path_bg = path.clone();
                let opened = cx
                    .background_executor()
                    .spawn(async move {
                        let byte_len = std::fs::metadata(&path_bg).map(|m| m.len()).unwrap_or(0);
                        crate::pdf::PdfDocState::open(&path_bg).and_then(|st| {
                            // 首屏直接按当前实际显示尺寸（物理像素）光栅化：
                            // 1:1、适应视图、甚至缩小窗口打开都一次到位，不靠 GPU 缩放整页位图。
                            let target_px = if fit_init && stage_w > 1.0 && stage_h > 1.0 {
                                pdf_fit_pixel_width(&st, 0, 0, stage_w, stage_h, dpr)
                            } else {
                                st.base_pixel_width(0, dpr)
                            };
                            let rendered = st.render_page_pixels(0, target_px, true)?;
                            Ok((Arc::new(st), rendered, byte_len))
                        })
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let mut prefetch_job = None;
                    {
                        let Some(tab) = this.tabs.get_mut(slot) else {
                            return;
                        };
                        if tab.uid != uid || tab.load_gen != gen {
                            return; // 标签关了或已经换成了别的文件
                        }
                        tab.loading = false;
                        match opened {
                            Ok((st, rendered, byte_len)) => {
                                let img = crate::tiled::make_render_image(
                                    rendered.bgra,
                                    rendered.width,
                                    rendered.height,
                                );
                                let render_width = rendered.width;
                                let (dw, dh) = st.display_size_for(0);
                                let pages = st.pages;
                                tab.loaded = Some(Loaded {
                                    image: pdf_placeholder_image(),
                                    width: dw,
                                    height: dh,
                                    bytes: byte_len,
                                    format: if ext == "ai" { "AI" } else { "PDF" },
                                    vector: None,
                                    tiled: None,
                                });
                                tab.pdf_pages = vec![None; pages];
                                if pages > 0 {
                                    tab.pdf_pages[0] = Some(PdfPageRender {
                                        width: render_width,
                                        image: img,
                                    });
                                }
                                tab.pdf_pages_doc = st.id;
                                tab.pdf_pages_gen = tab.pdf_pages_gen.wrapping_add(1);
                                tab.thumbs = vec![None; pages];
                                tab.thumb_doc = st.id;
                                tab.thumbs_pending.clear();
                                tab.pdf_text = vec![None; pages];
                                tab.pdf_text_doc = st.id;
                                tab.pdf_text_pending.clear();
                                tab.error = None;
                                tab.pdf_bookmarks = tab
                                    .path
                                    .as_ref()
                                    .and_then(|p| Some(crate::settings::load_pdf_bookmarks(p)))
                                    .unwrap_or_default();
                                tab.pdf = Some(st.clone());
                                prefetch_job = Some(st.clone());
                            }
                            Err(e) => {
                                tab.loaded = None;
                                tab.error = Some(e);
                            }
                        }
                    }
                    if let Some(st) = prefetch_job {
                        this.ensure_pdf_text_page(slot, st.clone(), 0, cx);
                        this.ensure_pdf_text_page(slot, st.clone(), 1, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        // 普通图片 / RAW / SVG / 动图：后台一次性读盘、解码、算统计和动图帧
        cx.spawn(async move |this, cx| {
            let path_bg = path.clone();
            let (loaded_res, stats, anim) = cx
                .background_executor()
                .spawn(async move { viewer::load_with_stats(&path_bg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.get_mut(slot) else {
                    return;
                };
                if tab.uid != uid || tab.load_gen != gen {
                    return; // 标签关了或已经换成了别的文件
                }
                tab.loading = false;
                tab.stats = stats;
                tab.anim = anim;
                tab.frame = 0;
                tab.paused = false;
                match loaded_res {
                    Ok(loaded) => {
                        tab.tiled = loaded
                            .tiled
                            .as_ref()
                            .map(|s| TiledState::new(s.clone()));
                        tab.loaded = Some(loaded);
                        tab.error = None;
                    }
                    Err(e) => {
                        tab.tiled = None;
                        tab.loaded = None;
                        tab.error = Some(e);
                    }
                }
                cx.notify();
                // 是动图就开播（重启会顶掉上一张贴图的循环）
                if slot == this.active.min(this.tabs.len().saturating_sub(1)) {
                    this.kick_anim(cx);
                }
            });
        })
        .detach();
    }

    /// 文件切换 / 标签切换后清掉旧搜索结果（保留输入框里的关键词）
    fn reset_search_results(&mut self) {
        self.search_hits.clear();
        self.search_kind = SearchKind::None;
        self.search_pos = 0;
        self.search_busy = false;
        self.search_dirty = !self.search_query.trim().is_empty();
        self.search_run_query.clear();
        self.search_for_tab = 0;
        self.search_gen = self.search_gen.wrapping_add(1);
    }

    /// 搜索框输入一个字符；返回 false 表示当前没聚焦搜索框
    fn search_append_char(&mut self, ch: char) -> bool {
        if !self.search_focused || ch.is_control() {
            return false;
        }
        if self.search_query.chars().count() < 80 {
            self.search_query.push(ch);
        }
        self.search_dirty = true;
        self.search_hits.clear();
        self.search_kind = SearchKind::None;
        self.search_pos = 0;
        self.search_busy = false;
        self.search_run_query.clear();
        self.search_gen = self.search_gen.wrapping_add(1);
        true
    }

    fn search_clear(&mut self, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.search_dirty = false;
        self.search_hits.clear();
        self.search_kind = SearchKind::None;
        self.search_pos = 0;
        self.search_busy = false;
        self.search_run_query.clear();
        self.search_for_tab = 0;
        self.search_gen = self.search_gen.wrapping_add(1);
        cx.notify();
    }

    /// 执行搜索：关键词变了就重新搜；没变就跳到下一个 / 上一个命中。
    /// PDF 搜索在后台线程跑（跨页文本提取可能耗时），图片模式按同级目录文件名匹配。
    fn execute_search(&mut self, backward: bool, cx: &mut Context<Self>) {
        let q = self.search_query.trim().to_string();
        if q.is_empty() {
            self.search_clear(cx);
            return;
        }
        let slot = self.active.min(self.tabs.len() - 1);
        let uid = self.tabs[slot].uid;
        let is_pdf = self.tabs[slot].pdf.is_some();

        if is_pdf {
            let can_cycle = self.search_kind == SearchKind::Pdf
                && self.search_for_tab == uid
                && self.search_run_query == q
                && !self.search_dirty
                && !self.search_hits.is_empty()
                && !self.search_busy;
            if can_cycle {
                self.step_search_hit(if backward { -1 } else { 1 }, cx);
                return;
            }
            if self.search_busy && self.search_for_tab == uid && self.search_run_query == q {
                return;
            }
            let Some(st) = self.tabs[slot].pdf.clone() else {
                return;
            };
            self.search_gen = self.search_gen.wrapping_add(1);
            let gen = self.search_gen;
            self.search_busy = true;
            self.search_dirty = false;
            self.search_run_query = q.clone();
            self.search_for_tab = uid;
            self.search_kind = SearchKind::Pdf;
            self.search_hits.clear();
            self.search_pos = 0;
            cx.notify();
            cx.spawn(async move |this, cx| {
                let q_bg = q.clone();
                let st_bg = st.clone();
                let hits = cx
                    .background_executor()
                    .spawn(async move { st_bg.search_text(&q_bg) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.search_gen != gen {
                        return;
                    }
                    this.search_busy = false;
                    if this.cur().uid != uid || this.search_query.trim() != q {
                        return;
                    }
                    this.search_hits = hits
                        .into_iter()
                        .map(|h| SearchHit {
                            page: h.page,
                            rects: h.rects,
                        })
                        .collect();
                    this.search_kind = SearchKind::Pdf;
                    this.search_for_tab = uid;
                    this.search_pos = 0;
                    cx.notify();
                    if let Some(hit) = this.search_hits.first().cloned() {
                        this.jump_pdf_search_hit(&hit, cx);
                    }
                });
            })
            .detach();
            return;
        }

        // 图片模式：按同级目录文件名匹配
        let can_cycle = self.search_kind == SearchKind::Image
            && self.search_for_tab == uid
            && self.search_run_query == q
            && !self.search_dirty
            && !self.search_hits.is_empty();
        if can_cycle {
            self.step_search_hit(if backward { -1 } else { 1 }, cx);
            return;
        }
        let ql = q.to_lowercase();
        let hits: Vec<SearchHit> = {
            let tab = &self.tabs[slot];
            tab.siblings
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let name = p.file_name()?.to_string_lossy().to_lowercase();
                    if name.contains(&ql) {
                        Some(SearchHit {
                            page: i,
                            rects: Vec::new(),
                        })
                    } else {
                        None
                    }
                })
                .collect()
        };
        self.search_kind = SearchKind::Image;
        self.search_for_tab = uid;
        self.search_run_query = q;
        self.search_dirty = false;
        self.search_pos = if backward {
            hits.len().saturating_sub(1)
        } else {
            0
        };
        self.search_hits = hits;
        cx.notify();
        if let Some(hit) = self.search_hits.get(self.search_pos).cloned() {
            self.jump_image_search_hit(&hit, cx);
        }
    }

    fn jump_pdf_search_hit(&mut self, hit: &SearchHit, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        if self.tabs[slot].pdf.is_none() {
            return;
        }
        if self.tabs[slot].pdf_page != hit.page {
            self.goto_pdf_page(hit.page, cx);
        }
        cx.notify();
    }

    fn jump_image_search_hit(&mut self, hit: &SearchHit, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        if self.tabs[slot].edit.is_some() {
            self.show_toast("正在编辑图片，请先保存或退出编辑再搜索切换".to_string(), cx);
            return;
        }
        let uid = self.tabs[slot].uid;
        let cur_idx = self.tabs[slot].index;
        if hit.page == cur_idx {
            cx.notify();
            return;
        }
        let Some(path) = self.tabs[slot].siblings.get(hit.page).cloned() else {
            return;
        };
        // load_into 会清掉搜索结果，这里先存下来，载入后再恢复，保证还能继续按 Enter 轮换
        let saved_hits = self.search_hits.clone();
        let saved_pos = self.search_pos;
        let saved_q = self.search_run_query.clone();
        let saved_kind = self.search_kind;
        let saved_selected = hit.clone();
        self.load_into(slot, path, cx);
        if self.tabs.get(slot).map(|t| t.uid) == Some(uid) {
            self.search_hits = saved_hits;
            self.search_pos = saved_pos;
            self.search_run_query = saved_q;
            self.search_kind = saved_kind;
            self.search_for_tab = uid;
            self.search_dirty = false;
            let _ = saved_selected;
            cx.notify();
        }
    }

    fn step_search_hit(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.search_hits.is_empty() {
            return;
        }
        let n = self.search_hits.len() as i32;
        self.search_pos = (((self.search_pos as i32 + delta) % n) + n) as usize % self.search_hits.len();
        let Some(hit) = self.search_hits.get(self.search_pos).cloned() else {
            return;
        };
        match self.search_kind {
            SearchKind::Pdf => self.jump_pdf_search_hit(&hit, cx),
            SearchKind::Image => self.jump_image_search_hit(&hit, cx),
            SearchKind::None => {}
        }
    }

    /// 把指定 PDF 页放进当前标签的 loaded（优先用已经渲染好的缓存）
    fn load_pdf_page_into_loaded(&mut self, slot: usize, page: usize) -> Result<(), String> {
        let (st, cached, rot, pages_gen) = {
            let tab = &self.tabs[slot];
            let Some(st) = tab.pdf.clone() else {
                return Ok(());
            };
            let cached = tab
                .pdf_pages
                .get(page)
                .and_then(|o| o.as_ref())
                .map(|p| p.image.clone());
            (st, cached, tab.rot, tab.pdf_pages_gen)
        };
        let img = if let Some(im) = cached {
            im
        } else {
            let dpr = self.dpr.max(1.0);
            let (sw, sh) = self.stage_size;
            let base_px = st.base_pixel_width_rot(page, dpr, rot);
            let fit_px = if sw > 1.0 && sh > 1.0 {
                pdf_fit_pixel_width(&st, page, rot, sw, sh, dpr)
            } else {
                base_px
            };
            let rendered = st.render_page_pixels_rot(page, fit_px, rot, true)?;
            let im = crate::tiled::make_render_image(rendered.bgra, rendered.width, rendered.height);
            if let Some(tab) = self.tabs.get_mut(slot) {
                if tab.pdf_pages_doc == st.id
                    && tab.pdf_pages_gen == pages_gen
                    && tab.pdf_pages.len() == st.pages
                {
                    tab.pdf_pages[page] = Some(PdfPageRender {
                        width: rendered.width,
                        image: im.clone(),
                    });
                }
            }
            im
        };
        let (dw, dh) = st.display_size_for(page);
        let byte_len = self.tabs[slot].loaded.as_ref().map(|l| l.bytes).unwrap_or(0);
        let fmt = if self.tabs[slot].ext() == "ai" { "AI" } else { "PDF" };
        let tab = &mut self.tabs[slot];
        tab.loaded = Some(Loaded {
            image: pdf_placeholder_image(),
            width: dw,
            height: dh,
            bytes: byte_len,
            format: fmt,
            vector: None,
            tiled: None,
        });
        Ok(())
    }

    /// 跳到 PDF 指定页（从 0 开始）。
    /// 适应视图下按页重新适配；连续滚动放大态下只把滚动位置定位到该页顶部，保持当前缩放。
    fn goto_pdf_page(&mut self, page: usize, cx: &mut Context<Self>) {
        self.page_input = None;
        self.pdf_sel = None;
        self.pdf_selecting = false;
        let i = self.active.min(self.tabs.len() - 1);
        let Some(st) = self.tabs[i].pdf.clone() else {
            return;
        };
        let total = st.pages;
        let page = page.min(total.saturating_sub(1));
        if !self.tabs[i].fit {
            let sw = self.stage_size.0.max(1.0);
            let sh = self.stage_size.1.max(1.0);
            let zoom = self.tabs[i].zoom;
            let rot = self.tabs[i].rot;
            let (boxes, total_h) = pdf_cont_layout(&st.page_sizes, zoom, sw, sh, rot);
            let (lo, hi) = pdf_scroll_bounds(total_h, sh);
            let top = boxes.get(page).map(|b| b.0).unwrap_or(0.0);
            let tab = &mut self.tabs[i];
            tab.pdf_page = page;
            tab.pdf_scroll = (top - PDF_PAGE_GAP).clamp(lo, hi);
            tab.pan = point(px(0.), px(0.));
        } else {
            match self.load_pdf_page_into_loaded(i, page) {
                Ok(()) => {
                    let tab = &mut self.tabs[i];
                    tab.pdf_page = page;
                    tab.pdf_scroll = 0.0;
                    tab.view = None;
                    tab.view_req = None;
                    tab.view_gen = tab.view_gen.wrapping_add(1);
                    tab.fit = true;
                    tab.zoom = 1.0;
                    tab.pan = point(px(0.), px(0.));
                    tab.error = None;
                }
                Err(e) => {
                    self.show_toast(format!("翻页失败：{e}"), cx);
                }
            }
        }
        // 当前页文本与相邻页预取（翻页更顺滑，同时不一次性渲染整本文档）
        let cur = self.tabs[i].pdf_page;
        self.ensure_pdf_text_page(i, st.clone(), cur, cx);
        if cur + 1 < st.pages {
            self.ensure_pdf_text_page(i, st.clone(), cur + 1, cx);
        }
        if cur > 0 {
            self.ensure_pdf_text_page(i, st.clone(), cur - 1, cx);
        }
        cx.notify();
    }

    /// 取消 PDF 页面显示缓存正在进行的后台渲染批次
    fn cancel_pdf_page_batch(tab: &mut Tab) {
        if let Some(c) = tab.pdf_pages_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        tab.pdf_pages_batch_gen = tab.pdf_pages_batch_gen.wrapping_add(1);
        tab.pdf_pages_req = None;
    }

    /// 只保留当前页附近的 PDF 页面显示缓存，避免连续翻看占用过多纹理内存
    fn evict_pdf_pages_around(&mut self, slot: usize, page: usize, keep_pages: &[(usize, u32)]) {
        let Some(tab) = self.tabs.get_mut(slot) else {
            return;
        };
        let lo = page.saturating_sub(3);
        let hi = page.saturating_add(4);
        for (i, img) in tab.pdf_pages.iter_mut().enumerate() {
            // 低倍率缩小时一屏可能同时显示很多页，当前页前后窗口不一定覆盖全部可见页；
            // 正在显示/预取的目标页绝不能清掉，否则会陷入「清掉→重绘→再清掉」的循环。
            if (i < lo || i >= hi)
                && !keep_pages.iter().any(|&(p, _)| p == i)
                && img.is_some()
            {
                *img = None;
            }
        }
    }

    /// 按当前显示尺寸在后台光栅化 PDF 页面显示缓存。
    /// `targets` 为 (页码, 目标物理像素宽)：缓存尺寸已匹配的页跳过；
    /// 缩放变化时取消旧批次并按新尺寸重绘，旧图在重绘完成前继续作为过渡显示。
    /// 这样缩小时按真实屏幕像素调用 PDFium 抗锯齿光栅化，不再把高分辨率整页图交给
    /// GPU 直接缩小（容易出现矢量字发锐 / 位图与文字发虚不一致）。
    fn ensure_pdf_pages(
        &mut self,
        slot: usize,
        st: Arc<crate::pdf::PdfDocState>,
        targets: &[(usize, u32)],
        cx: &mut Context<Self>,
    ) {
        let doc_id = st.id;
        let pages = st.pages;
        let Some(tab) = self.tabs.get(slot) else {
            return;
        };
        if tab.pdf_pages_doc != doc_id || tab.pdf_pages.len() != pages {
            return;
        }
        let rot = tab.rot;
        let mut wanted: Vec<(usize, u32)> = Vec::new();
        for &(page, target) in targets {
            if page >= pages {
                continue;
            }
            let min_w = crate::pdf::MIN_RENDER_WIDTH;
            let max_w = st.max_render_width_rot(page, rot).max(min_w as f32) as u32;
            let target = target.clamp(min_w, max_w);
            let cached = tab.pdf_pages.get(page).and_then(|o| o.as_ref());
            let need = match cached {
                Some(p) => pdf_render_width_needs_update(p.width, target),
                None => true,
            };
            if need && !wanted.iter().any(|&(p, _)| p == page) {
                wanted.push((page, target));
            }
        }
        if wanted.is_empty() {
            let need_cancel = tab.pdf_pages_cancel.is_some();
            let _ = tab;
            if need_cancel {
                if let Some(tab) = self.tabs.get_mut(slot) {
                    if let Some(c) = tab.pdf_pages_cancel.take() {
                        c.store(true, Ordering::Relaxed);
                    }
                    tab.pdf_pages_batch_gen = tab.pdf_pages_batch_gen.wrapping_add(1);
                    tab.pdf_pages_req = None;
                }
            }
            return;
        }
        // 已有在途批次已覆盖当前所有待渲染页（目标宽度一致）时不重复取消重排
        if tab.pdf_pages_cancel.is_some() {
            if let Some((req_doc, req_rot, req_jobs)) = tab.pdf_pages_req.as_ref() {
                if *req_doc == doc_id
                    && *req_rot == rot
                    && wanted
                        .iter()
                        .all(|w| req_jobs.iter().any(|r| r == w))
                {
                    return;
                }
            }
        }
        let cur_page = tab.pdf_page;
        let pages_gen = tab.pdf_pages_gen;
        wanted.sort_unstable_by_key(|&(p, _)| p);
        let key = (doc_id, rot, wanted.clone());
        let (batch_gen, cancel, exec_jobs) = {
            let tab = &mut self.tabs[slot];
            if let Some(c) = tab.pdf_pages_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            tab.pdf_pages_batch_gen = tab.pdf_pages_batch_gen.wrapping_add(1);
            let batch_gen = tab.pdf_pages_batch_gen;
            let cancel = Arc::new(AtomicBool::new(false));
            tab.pdf_pages_cancel = Some(cancel.clone());
            tab.pdf_pages_req = Some(key);
            let mut jobs = wanted;
            // 当前页优先，其余按页序补齐
            jobs.sort_by_key(|&(p, _)| if p == cur_page { 0usize } else { 1usize });
            (batch_gen, cancel, jobs)
        };
        cx.spawn(async move |this, cx| {
            for (page, target_w) in exec_jobs {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let st_page = st.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        st_page
                            .render_page_pixels_rot(page, target_w, rot, true)
                            .ok()
                    })
                    .await;
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let Some(rendered) = res else {
                    continue;
                };
                let width = rendered.width;
                let image = crate::tiled::make_render_image(
                    rendered.bgra,
                    rendered.width,
                    rendered.height,
                );
                let _ = this.update(cx, |this, cx| {
                    let Some(tab) = this.tabs.get_mut(slot) else {
                        return;
                    };
                    if tab.pdf_pages_doc != doc_id
                        || tab.pdf_pages_gen != pages_gen
                        || tab.pdf_pages_batch_gen != batch_gen
                        || tab.rot != rot
                        || cancel.load(Ordering::Relaxed)
                    {
                        return;
                    }
                    if page < tab.pdf_pages.len() {
                        tab.pdf_pages[page] = Some(PdfPageRender { width, image });
                        cx.notify();
                    }
                });
            }
            let _ = this.update(cx, |this, _cx| {
                if let Some(tab) = this.tabs.get_mut(slot) {
                    if tab.pdf_pages_doc == doc_id
                        && tab.pdf_pages_gen == pages_gen
                        && tab.pdf_pages_batch_gen == batch_gen
                    {
                        tab.pdf_pages_cancel = None;
                        tab.pdf_pages_req = None;
                    }
                }
            });
        })
        .detach();
    }

    /// 按需提取指定页的文本层（用于文本选择与悬停光标判断）
    fn ensure_pdf_text_page(
        &mut self,
        slot: usize,
        st: Arc<crate::pdf::PdfDocState>,
        page: usize,
        cx: &mut Context<Self>,
    ) {
        if page >= st.pages {
            return;
        }
        let id = st.id;
        let uid = {
            let Some(tab) = self.tabs.get_mut(slot) else {
                return;
            };
            if tab.pdf_text_doc != id
                || tab.pdf.as_ref().map(|p| p.id) != Some(id)
                || tab.pdf_text.get(page).map_or(true, |o| o.is_some())
                || !tab.pdf_text_pending.insert(page)
            {
                return;
            }
            tab.uid
        };
        let st_page = st.clone();
        cx.spawn(async move |this, cx| {
            let chars = cx
                .background_executor()
                .spawn(async move { st_page.page_text_chars(page) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.get_mut(slot) else {
                    return;
                };
                if tab.uid != uid || tab.pdf_text_doc != id {
                    return;
                }
                tab.pdf_text_pending.remove(&page);
                if page < tab.pdf_text.len() {
                    tab.pdf_text[page] = Some(Arc::new(chars));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 按需渲染某页缩略图（只在打开缩略图侧栏时请求当前页附近）
    fn ensure_pdf_thumb_page(
        &mut self,
        slot: usize,
        st: Arc<crate::pdf::PdfDocState>,
        page: usize,
        cx: &mut Context<Self>,
    ) {
        if page >= st.pages {
            return;
        }
        let id = st.id;
        let uid = {
            let Some(tab) = self.tabs.get_mut(slot) else {
                return;
            };
            if tab.thumb_doc != id
                || tab.pdf.as_ref().map(|p| p.id) != Some(id)
                || tab.thumbs.get(page).map_or(true, |o| o.is_some())
                || !tab.thumbs_pending.insert(page)
            {
                return;
            }
            tab.uid
        };
        let st_page = st.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { st_page.render_thumb(page).ok() })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.get_mut(slot) else {
                    return;
                };
                if tab.uid != uid || tab.thumb_doc != id {
                    return;
                }
                tab.thumbs_pending.remove(&page);
                let Some(png) = res else {
                    return;
                };
                if page < tab.thumbs.len() {
                    tab.thumbs[page] = Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 退出矢量局部重绘（缩回普通倍率 / 旋转、通道变化 / 换图）时取消任务并清掉局部图
    fn ensure_tiled_overview(
        &mut self,
        slot: usize,
        src: &Arc<crate::tiled::TiledSource>,
        rot: u16,
        chan: viewer::Channel,
    ) -> Option<Arc<gpui::RenderImage>> {
        ensure_tiled_overview_impl(&mut self.tabs, slot, src, rot, chan)
    }

    /// 大图分块渲染：确保当前可见区域有对应的解码任务或已解码位图。
    /// 每次只解码视口附近一块区域，后台完成后替换上层位图；整图概览始终作为底图。
    fn ensure_tiled_region(
        &mut self,
        slot: usize,
        src: Arc<crate::tiled::TiledSource>,
        req: crate::tiled::RegionRequest,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(slot) else {
            return;
        };
        if tab.loaded.as_ref().and_then(|l| l.tiled.as_ref()).map(|s| s.id) != Some(src.id) {
            return;
        }
        let Some(ts) = tab.tiled.as_mut() else {
            return;
        };
        ts.wanted = Some(req.clone());
        if let Some(b) = &ts.bitmap {
            if tiled_bitmap_ok(b, &req) {
                return;
            }
        }
        // 概览图分辨率已经接近当前屏幕需求（如适应窗口），不必额外解码
        if req.lod_milli <= src.overview_lod_milli().saturating_mul(160) / 100 {
            return;
        }
        if ts.pending {
            return;
        }
        let (ow, oh) = if req.rot == 90 || req.rot == 270 {
            (src.h, src.w)
        } else {
            (src.w, src.h)
        };
        let expanded = expand_tiled_request(&req, ow, oh);
        if ts.failed.as_ref() == Some(&expanded) {
            return;
        }
        ts.pending = true;
        ts.pending_gen = ts.pending_gen.wrapping_add(1);
        let gen = ts.pending_gen;
        let tab_uid = tab.uid;
        let src2 = src.clone();
        let src3 = src.clone();
        let req2 = expanded.clone();
        let req_dec = expanded;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { crate::tiled::decode_region(&src2, &req_dec) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.get_mut(slot) else {
                    return;
                };
                if tab.uid != tab_uid {
                    return;
                }
                let Some(ts) = tab.tiled.as_mut() else {
                    return;
                };
                if ts.src.id != src3.id || !ts.pending || ts.pending_gen != gen {
                    return;
                }
                ts.pending = false;
                match res {
                    Ok(r) => {
                        let actual_lod = if r.ow > 0.0 && r.w > 0 {
                            ((r.w as f32 / r.ow) * 1000.0).round() as u32
                        } else {
                            req2.lod_milli
                        };
                        let im = crate::tiled::make_render_image(r.bgra, r.w, r.h);
                        ts.bitmap = Some(TiledBitmap {
                            image: im,
                            ox: r.ox,
                            oy: r.oy,
                            ow: r.ow,
                            oh: r.oh,
                            rot: req2.rot,
                            chan: code_to_chan(req2.chan),
                            lod_milli: actual_lod.clamp(1, 1000),
                        });
                        ts.failed = None;
                    }
                    Err(_) => {
                        ts.failed = Some(req2.clone());
                    }
                }
                // 解码期间视口可能又动了：如果最新请求还没被满足，立刻接着解最新的一块
                let mut retry = None;
                if let Some(w) = ts.wanted.clone() {
                    let ok = ts.bitmap.as_ref().is_some_and(|b| tiled_bitmap_ok(b, &w));
                    let overview_enough =
                        w.lod_milli <= src3.overview_lod_milli().saturating_mul(160) / 100;
                    if !ok && !overview_enough {
                        retry = Some(w);
                    }
                }
                if let Some(w) = retry {
                    this.ensure_tiled_region(slot, src3.clone(), w, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_vector_crop(&mut self, slot: usize) {
        let Some(tab) = self.tabs.get_mut(slot) else { return };
        if tab.vec_crop.is_none()
            && tab.vec_crop_key.is_none()
            && tab.vec_crop_cancel.is_none()
        {
            return;
        }
        if let Some(c) = tab.vec_crop_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        tab.vec_crop = None;
        tab.vec_crop_key = None;
        tab.vec_crop_gen = tab.vec_crop_gen.wrapping_add(1);
    }

    /// SVG / EPS / 传统 AI 放大后按当前视口可见区域局部重绘：
    /// 只把屏幕露出的部分按物理像素重新光栅化，高倍缩放时线条与文字仍然锐利。
    fn ensure_vector_crop(
        &mut self,
        slot: usize,
        key: VecCropKey,
        src: Arc<viewer::VectorSource>,
        cx: &mut Context<Self>,
    ) {
        let same = self.tabs.get(slot).is_some_and(|t| {
            t.vec_crop_key.as_ref() == Some(&key) && t.vec_crop_cancel.is_some()
        });
        if same {
            return;
        }
        let (gen, cancel) = {
            let Some(tab) = self.tabs.get_mut(slot) else { return };
            if let Some(c) = tab.vec_crop_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            tab.vec_crop = None;
            tab.vec_crop_key = Some(key.clone());
            tab.vec_crop_gen = tab.vec_crop_gen.wrapping_add(1);
            let gen = tab.vec_crop_gen;
            let cancel = Arc::new(AtomicBool::new(false));
            tab.vec_crop_cancel = Some(cancel.clone());
            (gen, cancel)
        };
        let tab_uid = key.tab_uid;
        let k = key.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let u0 = k.x as f32 / k.full_w.max(1) as f32;
                    let v0 = k.y as f32 / k.full_h.max(1) as f32;
                    let u1 = (k.x + k.w) as f32 / k.full_w.max(1) as f32;
                    let v1 = (k.y + k.h) as f32 / k.full_h.max(1) as f32;
                    let buf = src.render_frac(u0, v0, u1, v1, k.w, k.h).ok()?;
                    Some((k, viewer::encode_png_bytes(&buf)))
                })
                .await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let Some((k, png)) = res else { return };
            let image = Arc::new(Image::from_bytes(ImageFormat::Png, png));
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.get_mut(slot) else { return };
                if tab.uid != tab_uid
                    || tab.vec_crop_gen != gen
                    || cancel.load(Ordering::Relaxed)
                {
                    return;
                }
                let fw = k.full_w.max(1) as f32;
                let fh = k.full_h.max(1) as f32;
                let (iw, ih) = tab.dims();
                let crop = VecCropRender {
                    image,
                    left: k.x as f32 / fw * iw,
                    top: k.y as f32 / fh * ih,
                    w: k.w as f32 / fw * iw,
                    h: k.h as f32 / fh * ih,
                };
                tab.vec_crop = Some(crop);
                cx.notify();
            });
        })
        .detach();
    }

    /// 退出超高倍局部渲染时取消在途任务并清掉局部图
    fn clear_pdf_crops(&mut self, slot: usize) {
        let Some(tab) = self.tabs.get_mut(slot) else { return };
        if tab.pdf_crops.is_empty()
            && tab.pdf_crop_keys.is_none()
            && tab.pdf_crop_cancel.is_none()
        {
            return;
        }
        if let Some(c) = tab.pdf_crop_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        tab.pdf_crops.clear();
        tab.pdf_crop_keys = None;
        tab.pdf_crop_gen = tab.pdf_crop_gen.wrapping_add(1);
    }

    /// 超高倍缩放时对可见页面区域做局部高分辨率重光栅化。
    /// 每次只渲染当前视口露出的页面部分（像素尺寸约等于窗口物理像素），
    /// 因此无论放到 4000% 还是更高，屏幕上的矢量 / 文字都按当前物理像素清晰呈现。
    #[allow(clippy::too_many_arguments)]
    fn ensure_pdf_crops(
        &mut self,
        slot: usize,
        st: Arc<crate::pdf::PdfDocState>,
        boxes: &[(f32, f32, f32)],
        scroll: f32,
        pan_x: f32,
        stage_w: f32,
        stage_h: f32,
        cx: &mut Context<Self>,
    ) {
        let dpr = self.dpr.max(1.0);
        let rot = self.tabs.get(slot).map(|t| t.rot).unwrap_or(0);
        let mut keys: Vec<PdfCropKey> = Vec::new();
        for (i, &(pt, pw_box, ph_box)) in boxes.iter().enumerate() {
            let top = pt - scroll;
            let w = pw_box.max(1.0);
            let h = ph_box.max(1.0);
            let left = (stage_w - w) / 2.0 + pan_x;
            let vx0 = left.max(0.0);
            let vx1 = (left + w).min(stage_w);
            let vy0 = top.max(0.0);
            let vy1 = (top + h).min(stage_h);
            if vx1 - vx0 < 1.0 || vy1 - vy0 < 1.0 {
                continue;
            }
            let page_px_w = ((w * dpr).round() as u32).max(1);
            let page_px_h = ((h * dpr).round() as u32).max(1);
            let x0 = ((((vx0 - left) / w).clamp(0.0, 1.0)) * page_px_w as f32).floor() as u32;
            let y0 = ((((vy0 - top) / h).clamp(0.0, 1.0)) * page_px_h as f32).floor() as u32;
            let x1 = ((((vx1 - left) / w).clamp(0.0, 1.0)) * page_px_w as f32).ceil() as u32;
            let y1 = ((((vy1 - top) / h).clamp(0.0, 1.0)) * page_px_h as f32).ceil() as u32;
            let x1 = x1.min(page_px_w);
            let y1 = y1.min(page_px_h);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            keys.push(PdfCropKey {
                doc: st.id,
                page: i,
                page_px_w,
                page_px_h,
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            });
        }
        if keys.is_empty() {
            self.clear_pdf_crops(slot);
            return;
        }
        let same = self.tabs.get(slot).is_some_and(|t| {
            t.pdf_crop_doc == st.id
                && t.pdf_crop_keys.as_ref() == Some(&keys)
                && t.pdf_crop_cancel.is_some()
        });
        if same {
            return;
        }
        let doc_id = st.id;
        let pages = st.pages;
        let (gen, cancel) = {
            let tab = &mut self.tabs[slot];
            if let Some(c) = tab.pdf_crop_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            tab.pdf_crop_gen = tab.pdf_crop_gen.wrapping_add(1);
            let gen = tab.pdf_crop_gen;
            // 平移/滚动时保留上一块局部图作为过渡，等新区域渲染好再替换，避免拖动后先变糊或空白
            let same_doc = tab.pdf_crop_doc == doc_id && tab.pdf_crops.len() == pages;
            if !same_doc {
                tab.pdf_crops = vec![None; pages];
            }
            for (i, c) in tab.pdf_crops.iter_mut().enumerate() {
                if let Some(crop) = c {
                    let Some(&(_, pw_box, ph_box)) = boxes.get(i) else {
                        *c = None;
                        continue;
                    };
                    let fw = ((pw_box.max(1.0) * dpr).round() as u32).max(1);
                    let fh = ((ph_box.max(1.0) * dpr).round() as u32).max(1);
                    if crop.full_w != fw || crop.full_h != fh {
                        *c = None;
                    }
                }
            }
            tab.pdf_crop_doc = doc_id;
            tab.pdf_crop_keys = Some(keys.clone());
            let cancel = Arc::new(AtomicBool::new(false));
            tab.pdf_crop_cancel = Some(cancel.clone());
            (gen, cancel)
        };
        let layout: Vec<(f32, f32, f32)> = boxes.to_vec();
        cx.spawn(async move |this, cx| {
            for k in keys {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let st_page = st.clone();
                let kk = k.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        st_page
                            .render_region_pixels_rot(
                                kk.page,
                                kk.page_px_w,
                                kk.page_px_h,
                                kk.x,
                                kk.y,
                                kk.w,
                                kk.h,
                                rot,
                                true,
                            )
                            .ok()
                    })
                    .await;
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let Some(rendered) = res else { continue };
                let image = crate::tiled::make_render_image(
                    rendered.bgra,
                    rendered.width,
                    rendered.height,
                );
                let _ = this.update(cx, |this, cx| {
                    let Some(tab) = this.tabs.get_mut(slot) else {
                        return;
                    };
                    if tab.pdf_crop_doc != doc_id
                        || tab.pdf_crop_gen != gen
                        || tab.rot != rot
                        || cancel.load(Ordering::Relaxed)
                    {
                        return;
                    }
                    let Some(&(_, pw_box, ph_box)) = layout.get(k.page) else {
                        return;
                    };
                    let fw = k.page_px_w.max(1) as f32;
                    let fh = k.page_px_h.max(1) as f32;
                    let crop = PdfCropRender {
                        image,
                        left: k.x as f32 * pw_box / fw,
                        top: k.y as f32 * ph_box / fh,
                        w: k.w as f32 * pw_box / fw,
                        h: k.h as f32 * ph_box / fh,
                        full_w: k.page_px_w,
                        full_h: k.page_px_h,
                    };
                    if k.page < tab.pdf_crops.len() {
                        tab.pdf_crops[k.page] = Some(crop);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn step_pdf_page(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(st) = self.cur().pdf.as_ref() else {
            return;
        };
        let total = st.pages as i32;
        let cur = self.cur().pdf_page as i32;
        let next = (cur + delta).clamp(0, (total - 1).max(0));
        if next != cur {
            self.goto_pdf_page(next as usize, cx);
        }
    }

    /// 添加 / 移除当前页的 PDF 用户书签，并写回本地文件
    fn toggle_pdf_bookmark(&mut self, page: usize, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let tab = &mut self.tabs[slot];
        if let Some(pos) = tab.pdf_bookmarks.iter().position(|&p| p == page) {
            tab.pdf_bookmarks.remove(pos);
        } else {
            tab.pdf_bookmarks.push(page);
            tab.pdf_bookmarks.sort_unstable();
        }
        if let Some(path) = tab.path.clone() {
            crate::settings::save_pdf_bookmarks(&path, &tab.pdf_bookmarks);
        }
        cx.notify();
    }

    /// 统一的上一页 / 下一页：PDF 翻页，普通图片切换同目录相邻图片
    fn nav(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.cur().pdf.is_some() {
            self.step_pdf_page(delta, cx);
        } else {
            self.step(delta as isize, cx);
        }
    }

    /// 点击底栏页码，进入手动输入跳转页状态
    fn begin_page_input(&mut self, cx: &mut Context<Self>) {
        if self.cur().pdf.is_some() {
            self.search_focused = false;
            self.page_input = Some(String::new());
            cx.notify();
        }
    }

    /// 回车确认页码跳转；空输入视为取消，越界给出提示
    fn commit_page_input(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.page_input.take() else {
            return;
        };
        if s.trim().is_empty() {
            cx.notify();
            return;
        }
        let total = self.cur().pdf.as_ref().map(|p| p.pages).unwrap_or(0);
        match s.parse::<usize>() {
            Ok(n) if n >= 1 && n <= total => self.goto_pdf_page(n - 1, cx),
            _ => {
                self.show_toast(format!("页码无效，请输入 1 ~ {total} 之间的页码"), cx);
                cx.notify();
            }
        }
    }

    /// 进入 / 退出图片编辑模式
    fn toggle_edit(&mut self, cx: &mut Context<Self>) {
        if self.split_on {
            self.show_toast("请先退出分栏对比再进入图片编辑".to_string(), cx);
            return;
        }
        if self.cur().edit.is_some() {
            self.exit_edit(cx);
            return;
        }
        let slot = self.active.min(self.tabs.len() - 1);
        if self.tabs[slot].pdf.is_some() {
            return;
        }
        let Some(path) = self.tabs[slot].path.clone() else {
            return;
        };
        if self.tabs[slot].loaded.is_none() {
            return;
        }
        if self.tabs[slot].anim.is_some() {
            self.show_toast("动图暂不支持裁切编辑".to_string(), cx);
            return;
        }
        let (rot, chan) = (self.tabs[slot].rot, self.tabs[slot].chan);
        match viewer::edit_work_buffer(&path, rot, chan) {
            Ok(buf) => {
                let mut session = EditSession::new(buf);
                session.dirty = false;
                let tab = &mut self.tabs[slot];
                tab.edit = Some(session);
                tab.fit = true;
                tab.zoom = 1.0;
                tab.pan = point(px(0.), px(0.));
            }
            Err(e) => {
                self.show_toast(format!("无法进入编辑：{e}"), cx);
            }
        }
        self.overwrite_armed = false;
        cx.notify();
    }

    fn exit_edit(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let dirty = self
            .tabs
            .get_mut(slot)
            .and_then(|t| t.edit.take())
            .map(|e| e.dirty)
            .unwrap_or(false);
        self.overwrite_armed = false;
        self.edit_view = None;
        cx.notify();
        if dirty {
            self.show_toast("已退出编辑，未保存的修改已放弃".to_string(), cx);
        }
    }

    /// 进入裁切选区模式：重置为整张图范围，等待在画布上拖动
    fn edit_begin_crop(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        if let Some(e) = self.tabs.get_mut(slot).and_then(|t| t.edit.as_mut()) {
            e.crop_mode = true;
            e.crop = [0.0, 0.0, e.ewidth as f32, e.eheight as f32];
            e.drag = None;
        }
        self.overwrite_armed = false;
        cx.notify();
    }

    fn edit_cancel_crop(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        if let Some(e) = self.tabs.get_mut(slot).and_then(|t| t.edit.as_mut()) {
            e.crop_mode = false;
            e.crop = [0.0, 0.0, e.ewidth as f32, e.eheight as f32];
            e.drag = None;
        }
        self.overwrite_armed = false;
        cx.notify();
    }

    fn edit_apply_crop(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let outcome = if let Some(e) = self.tabs.get_mut(slot).and_then(|t| t.edit.as_mut()) {
            let ew = e.ewidth as i32;
            let eh = e.eheight as i32;
            let x = (e.crop[0].round() as i32).clamp(0, ew - 1);
            let y = (e.crop[1].round() as i32).clamp(0, eh - 1);
            let right = ((e.crop[0] + e.crop[2]).round() as i32).clamp(x + 1, ew);
            let bottom = ((e.crop[1] + e.crop[3]).round() as i32).clamp(y + 1, eh);
            let w = (right - x) as u32;
            let h = (bottom - y) as u32;
            if w < 2 || h < 2 {
                Err("裁切区域太小".to_string())
            } else {
                let cropped = image::imageops::crop_imm(&e.buf, x as u32, y as u32, w, h).to_image();
                e.buf = cropped;
                e.refresh();
                e.crop_mode = false;
                e.dirty = true;
                Ok((e.ewidth, e.eheight))
            }
        } else {
            Err("当前没有正在编辑的图片".to_string())
        };
        self.overwrite_armed = false;
        match outcome {
            Ok((w, h)) => self.show_toast(format!("已裁切为 {w} × {h}"), cx),
            Err(e) => self.show_toast(e, cx),
        }
        cx.notify();
    }

    /// 编辑会话内旋转（delta=±90 / 180），基于工作像素
    fn edit_rotate(&mut self, delta: i32, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        if let Some(e) = self.tabs.get_mut(slot).and_then(|t| t.edit.as_mut()) {
            e.buf = match delta.rem_euclid(360) {
                90 => image::imageops::rotate90(&e.buf),
                180 => image::imageops::rotate180(&e.buf),
                270 => image::imageops::rotate270(&e.buf),
                _ => e.buf.clone(),
            };
            e.refresh();
            e.crop_mode = false;
            e.dirty = true;
        }
        self.overwrite_armed = false;
        cx.notify();
    }

    fn edit_flip(&mut self, horizontal: bool, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        if let Some(e) = self.tabs.get_mut(slot).and_then(|t| t.edit.as_mut()) {
            e.buf = if horizontal {
                image::imageops::flip_horizontal(&e.buf)
            } else {
                image::imageops::flip_vertical(&e.buf)
            };
            e.refresh();
            e.crop_mode = false;
            e.dirty = true;
        }
        self.overwrite_armed = false;
        cx.notify();
    }

    /// 放弃当前编辑修改，恢复到进入编辑时的图像
    fn edit_reset(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let Some(path) = self.tabs[slot].path.clone() else {
            return;
        };
        let (rot, chan) = (self.tabs[slot].rot, self.tabs[slot].chan);
        match viewer::edit_work_buffer(&path, rot, chan) {
            Ok(buf) => {
                if let Some(e) = self.tabs.get_mut(slot).and_then(|t| t.edit.as_mut()) {
                    let mut fresh = EditSession::new(buf);
                    fresh.crop_mode = false;
                    *e = fresh;
                }
                self.overwrite_armed = false;
                cx.notify();
            }
            Err(e) => self.show_toast(format!("重置失败：{e}"), cx),
        }
    }

    /// 画布按下：裁切模式下开始拖拽选区 / 移动 / 调整角点
    fn edit_crop_mouse_down(&mut self, pos: (f32, f32), cx: &mut Context<Self>) {
        let Some((ix, iy, dw, dh)) = self.edit_view else {
            return;
        };
        if dw <= 0.0 || dh <= 0.0 {
            return;
        }
        let slot = self.active.min(self.tabs.len() - 1);
        let Some(e) = self.tabs.get_mut(slot).and_then(|t| t.edit.as_mut()) else {
            return;
        };
        if !e.crop_mode {
            return;
        }
        if pos.0 < ix || pos.0 > ix + dw || pos.1 < iy || pos.1 > iy + dh {
            return;
        }
        let ew = e.ewidth as f32;
        let eh = e.eheight as f32;
        let px = ((pos.0 - ix) / dw * ew).clamp(0.0, ew);
        let py = ((pos.1 - iy) / dh * eh).clamp(0.0, eh);
        let crop = e.crop;
        let full = crop[0] <= 0.5
            && crop[1] <= 0.5
            && crop[0] + crop[2] >= ew - 0.5
            && crop[1] + crop[3] >= eh - 0.5;
        let x0 = ix + crop[0] / ew * dw;
        let y0 = iy + crop[1] / eh * dh;
        let x1 = ix + (crop[0] + crop[2]) / ew * dw;
        let y1 = iy + (crop[1] + crop[3]) / eh * dh;
        let tol = 11.0_f32;
        let near_l = (pos.0 - x0).abs() <= tol;
        let near_r = (pos.0 - x1).abs() <= tol;
        let near_t = (pos.1 - y0).abs() <= tol;
        let near_b = (pos.1 - y1).abs() <= tol;
        let mode = if !full && near_l && near_t {
            CropDragMode::ResizeTL
        } else if !full && near_r && near_t {
            CropDragMode::ResizeTR
        } else if !full && near_l && near_b {
            CropDragMode::ResizeBL
        } else if !full && near_r && near_b {
            CropDragMode::ResizeBR
        } else if !full && pos.0 >= x0 && pos.0 <= x1 && pos.1 >= y0 && pos.1 <= y1 {
            CropDragMode::Move
        } else {
            CropDragMode::New
        };
        e.drag = Some(CropDrag {
            mode,
            start_img: (px, py),
            orig: crop,
        });
        self.overwrite_armed = false;
        cx.notify();
    }

    /// 画布移动：更新裁切框
    fn edit_crop_mouse_move(&mut self, pos: (f32, f32), cx: &mut Context<Self>) {
        let Some((ix, iy, dw, dh)) = self.edit_view else {
            return;
        };
        if dw <= 0.0 || dh <= 0.0 {
            return;
        }
        let slot = self.active.min(self.tabs.len() - 1);
        let Some(e) = self.tabs.get_mut(slot).and_then(|t| t.edit.as_mut()) else {
            return;
        };
        let Some(drag) = e.drag else {
            return;
        };
        let ew = e.ewidth as f32;
        let eh = e.eheight as f32;
        let cur_x = ((pos.0 - ix) / dw * ew).clamp(0.0, ew);
        let cur_y = ((pos.1 - iy) / dh * eh).clamp(0.0, eh);
        let [ox, oy, ow, oh] = drag.orig;
        let (nx, ny, nw, nh) = match drag.mode {
            CropDragMode::New => {
                let left = drag.start_img.0.min(cur_x);
                let top = drag.start_img.1.min(cur_y);
                let right = drag.start_img.0.max(cur_x);
                let bottom = drag.start_img.1.max(cur_y);
                (left, top, (right - left).max(1.0), (bottom - top).max(1.0))
            }
            CropDragMode::Move => {
                let dx = (cur_x - drag.start_img.0).clamp(-ox, (ew - (ox + ow)).max(0.0));
                let dy = (cur_y - drag.start_img.1).clamp(-oy, (eh - (oy + oh)).max(0.0));
                (ox + dx, oy + dy, ow, oh)
            }
            CropDragMode::ResizeTL => {
                let ex = ox + ow;
                let ey = oy + oh;
                let left = cur_x.clamp(0.0, (ex - 2.0).max(0.0));
                let top = cur_y.clamp(0.0, (ey - 2.0).max(0.0));
                (left, top, ex - left, ey - top)
            }
            CropDragMode::ResizeTR => {
                let ey = oy + oh;
                let right = cur_x.clamp((ox + 2.0).min(ew), ew);
                let top = cur_y.clamp(0.0, (ey - 2.0).max(0.0));
                (ox, top, right - ox, ey - top)
            }
            CropDragMode::ResizeBL => {
                let ex = ox + ow;
                let left = cur_x.clamp(0.0, (ex - 2.0).max(0.0));
                let bottom = cur_y.clamp((oy + 2.0).min(eh), eh);
                (left, oy, ex - left, bottom - oy)
            }
            CropDragMode::ResizeBR => {
                let right = cur_x.clamp((ox + 2.0).min(ew), ew);
                let bottom = cur_y.clamp((oy + 2.0).min(eh), eh);
                (ox, oy, right - ox, bottom - oy)
            }
        };
        e.crop = [nx, ny, nw.max(1.0), nh.max(1.0)];
        cx.notify();
    }

    fn edit_crop_mouse_up(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        if let Some(e) = self.tabs.get_mut(slot).and_then(|t| t.edit.as_mut()) {
            if let Some(drag) = e.drag {
                if matches!(drag.mode, CropDragMode::New) && (e.crop[2] < 4.0 || e.crop[3] < 4.0) {
                    e.crop = drag.orig;
                }
                e.drag = None;
                cx.notify();
            }
        }
    }

    /// 另存为（默认建议 PNG，可选 JPEG / WebP 等）
    fn edit_save_as(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let Some(path) = self.tabs[slot].path.clone() else {
            return;
        };
        if self.tabs[slot].edit.is_none() {
            return;
        }
        let dir = path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("image");
        let suggested = format!("{stem}_编辑.png");
        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut target))) = rx.await {
                if target.extension().is_none() {
                    target.set_extension("png");
                }
                let _ = this.update(cx, |this, cx| {
                    this.save_edit_to(slot, target, cx);
                });
            }
        })
        .detach();
    }

    /// 覆盖保存：原格式支持时二次点击确认后写回原文件
    fn edit_overwrite(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let Some(path) = self.tabs[slot].path.clone() else {
            return;
        };
        if self.tabs[slot].edit.is_none() {
            return;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !viewer::can_overwrite_ext(&ext) {
            self.show_toast("当前格式不支持直接覆盖，请使用「另存为」保存为 PNG / JPEG 等".to_string(), cx);
            return;
        }
        if !self.overwrite_armed {
            self.overwrite_armed = true;
            cx.notify();
            return;
        }
        self.overwrite_armed = false;
        self.save_edit_to(slot, path, cx);
    }

    /// 后台编码写盘，完成后重新载入保存后的文件并退出编辑状态
    fn save_edit_to(&mut self, slot: usize, target: PathBuf, cx: &mut Context<Self>) {
        let Some(buf) = self
            .tabs
            .get(slot)
            .and_then(|t| t.edit.as_ref())
            .map(|e| e.buf.clone())
        else {
            return;
        };
        let target_for_save = target.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { viewer::save_rgba_as(&buf, &target_for_save) })
                .await;
            let _ = this.update(cx, |this, cx| match res {
                Ok(()) => {
                    let name = target
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    this.load_into(slot, target.clone(), cx);
                    this.show_toast(format!("已保存：{name}"), cx);
                }
                Err(e) => this.show_toast(format!("保存失败：{e}"), cx),
            });
        })
        .detach();
    }

    /// 顶部浮动提示，几秒后自动消失
    fn show_toast(&mut self, msg: String, cx: &mut Context<Self>) {
        self.toast = Some(msg);
        self.toast_gen = self.toast_gen.wrapping_add(1);
        let gen = self.toast_gen;
        cx.notify();
        let timer = cx
            .background_executor()
            .timer(std::time::Duration::from_secs(3));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this.toast_gen == gen {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ---------- 软件更新 ----------

    fn schedule_auto_update_check(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(2))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.auto_update && matches!(this.update_state, UpdateUi::Idle) {
                    this.start_check_update(false, cx);
                }
            });
        })
        .detach();
    }

    fn start_check_update(&mut self, manual: bool, cx: &mut Context<Self>) {
        if matches!(
            self.update_state,
            UpdateUi::Checking
                | UpdateUi::Downloading { .. }
                | UpdateUi::Ready { .. }
                | UpdateUi::Installing
        ) {
            return;
        }
        self.update_gen = self.update_gen.wrapping_add(1);
        let gen = self.update_gen;
        if let Some(c) = self.update_cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        self.update_state = UpdateUi::Checking;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { crate::update::check_update() });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.update_gen != gen {
                    return;
                }
                match res {
                    Ok(result) => {
                        if result.newer {
                            let version = result.latest.version.clone();
                            this.update_state = UpdateUi::Available(result.latest);
                            if !manual {
                                this.show_toast(
                                    format!("发现新版本 v{version}，可在设置中心更新"),
                                    cx,
                                );
                            }
                        } else {
                            this.update_state = UpdateUi::UpToDate;
                            if manual {
                                this.show_toast(
                                    format!(
                                        "当前已是最新版本 v{}",
                                        crate::update::APP_VERSION
                                    ),
                                    cx,
                                );
                            }
                        }
                    }
                    Err(e) => {
                        if manual {
                            this.update_state = UpdateUi::Failed { msg: e, info: None };
                        } else {
                            // 启动时自动检查失败不打扰用户
                            this.update_state = UpdateUi::Idle;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_download_update(&mut self, info: crate::update::UpdateInfo, cx: &mut Context<Self>) {
        if matches!(
            self.update_state,
            UpdateUi::Downloading { .. } | UpdateUi::Installing
        ) {
            return;
        }
        self.update_gen = self.update_gen.wrapping_add(1);
        let gen = self.update_gen;
        if let Some(c) = self.update_cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.update_cancel = Some(cancel.clone());
        self.update_state = UpdateUi::Downloading {
            info: info.clone(),
            downloaded: 0,
            total: 0,
        };
        cx.notify();

        let shared = Arc::new(Mutex::new(DownloadShared::default()));
        let shared_bg = shared.clone();
        let info_bg = info.clone();
        std::thread::spawn(move || {
            let res = crate::update::download_installer(
                &info_bg,
                &cancel,
                |downloaded, total| {
                    let mut s = shared_bg.lock().unwrap_or_else(|e| e.into_inner());
                    s.downloaded = downloaded;
                    s.total = total;
                },
            )
            .map_err(|e| e.to_string());
            let mut s = shared_bg.lock().unwrap_or_else(|e| e.into_inner());
            s.done = Some(res);
        });

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let (downloaded, total, done) = {
                    let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (s.downloaded, s.total, s.done.clone())
                };
                let mut stop = false;
                let res = this.update(cx, |this, cx| {
                    if this.update_gen != gen {
                        stop = true;
                        return;
                    }
                    if let Some(result) = done {
                        this.update_cancel = None;
                        match result {
                            Ok(path) => {
                                this.update_state = UpdateUi::Ready {
                                    info: info.clone(),
                                    path,
                                };
                            }
                            Err(msg) => {
                                this.update_state = UpdateUi::Failed {
                                    msg,
                                    info: Some(info.clone()),
                                };
                            }
                        }
                        cx.notify();
                        stop = true;
                        return;
                    }
                    let changed = if let UpdateUi::Downloading {
                        downloaded: d,
                        total: t,
                        ..
                    } = &mut this.update_state
                    {
                        let ch = *d != downloaded || *t != total;
                        *d = downloaded;
                        *t = total;
                        ch
                    } else {
                        false
                    };
                    if changed {
                        cx.notify();
                    }
                });
                if res.is_err() || stop {
                    break;
                }
            }
        })
        .detach();
    }

    fn cancel_download_update(&mut self, cx: &mut Context<Self>) {
        let info = match &self.update_state {
            UpdateUi::Downloading { info, .. } => Some(info.clone()),
            _ => None,
        };
        let Some(info) = info else { return };
        self.update_gen = self.update_gen.wrapping_add(1);
        if let Some(c) = self.update_cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        self.update_state = UpdateUi::Available(info);
        cx.notify();
    }

    fn install_downloaded_update(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if matches!(self.update_state, UpdateUi::Installing) {
            return;
        }
        match crate::update::launch_installer(&path) {
            Ok(()) => {
                self.update_state = UpdateUi::Installing;
                cx.notify();
                cx.spawn(async move |_this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1000))
                        .await;
                    std::process::exit(0);
                })
                .detach();
            }
            Err(e) => self.show_toast(format!("无法启动安装程序：{e}"), cx),
        }
    }

    fn open_update_page(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Err(e) = crate::update::open_release_page(url) {
            self.show_toast(e, cx);
        }
    }

    // ---------- OCR 模型插件与文字识别 ----------

    fn start_ocr_model_download(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if matches!(self.ocr_model_state, OcrModelState::Downloading { .. }) {
            return;
        }
        let Some(pack) = crate::ocr::find_model(id) else {
            return;
        };
        self.ocr_model_gen = self.ocr_model_gen.wrapping_add(1);
        let gen = self.ocr_model_gen;
        if let Some(c) = self.ocr_model_cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.ocr_model_cancel = Some(cancel.clone());
        self.ocr_model_state = OcrModelState::Downloading {
            id: pack.id,
            name: pack.name,
            downloaded: 0,
            total: 0,
        };
        cx.notify();

        let shared = Arc::new(Mutex::new(DownloadShared::default()));
        let shared_bg = shared.clone();
        std::thread::spawn(move || {
            let res = crate::ocr::download_model(id, &cancel, |downloaded, total| {
                let mut s = shared_bg.lock().unwrap_or_else(|e| e.into_inner());
                s.downloaded = downloaded;
                s.total = total;
            });
            let mut s = shared_bg.lock().unwrap_or_else(|e| e.into_inner());
            s.done = Some(res.map(|()| PathBuf::new()));
        });

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let (downloaded, total, done) = {
                    let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (s.downloaded, s.total, s.done.clone())
                };
                let mut stop = false;
                let res = this.update(cx, |this, cx| {
                    if this.ocr_model_gen != gen {
                        stop = true;
                        return;
                    }
                    if let Some(result) = done {
                        this.ocr_model_cancel = None;
                        match result {
                            Ok(_) => {
                                this.ocr_model_state = OcrModelState::Idle;
                                this.ocr_active = crate::ocr::active_model();
                                this.show_toast(format!("{} 已安装并启用", pack.name), cx);
                            }
                            Err(msg) => {
                                if msg.contains("取消") {
                                    this.ocr_model_state = OcrModelState::Idle;
                                } else {
                                    this.ocr_model_state = OcrModelState::Failed {
                                        id: pack.id,
                                        name: pack.name,
                                        msg,
                                    };
                                }
                            }
                        }
                        cx.notify();
                        stop = true;
                        return;
                    }
                    let changed = if let OcrModelState::Downloading {
                        downloaded: d,
                        total: t,
                        ..
                    } = &mut this.ocr_model_state
                    {
                        let ch = *d != downloaded || *t != total;
                        *d = downloaded;
                        *t = total;
                        ch
                    } else {
                        false
                    };
                    if changed {
                        cx.notify();
                    }
                });
                if res.is_err() || stop {
                    break;
                }
            }
        })
        .detach();
    }

    fn cancel_ocr_model_download(&mut self, cx: &mut Context<Self>) {
        self.ocr_model_gen = self.ocr_model_gen.wrapping_add(1);
        if let Some(c) = self.ocr_model_cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        self.ocr_model_state = OcrModelState::Idle;
        cx.notify();
    }

    fn remove_ocr_model(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if matches!(self.ocr_model_state, OcrModelState::Downloading { id: did, .. } if did == id) {
            return;
        }
        match crate::ocr::remove_model(id) {
            Ok(()) => {
                self.ocr_active = crate::ocr::active_model();
                if matches!(&self.ocr_model_state, OcrModelState::Failed { id: fid, .. } if *fid == id) {
                    self.ocr_model_state = OcrModelState::Idle;
                }
                let name = crate::ocr::find_model(id).map(|m| m.name).unwrap_or("模型");
                self.show_toast(format!("已删除 {name}"), cx);
            }
            Err(e) => self.show_toast(e, cx),
        }
        cx.notify();
    }

    fn select_ocr_model(&mut self, id: &'static str, cx: &mut Context<Self>) {
        match crate::ocr::set_active(id) {
            Ok(()) => {
                self.ocr_active = Some(id.to_string());
                cx.notify();
            }
            Err(e) => self.show_toast(e, cx),
        }
    }

    /// 复制当前标签为另一份独立标签（共享已解码贴图与 PDF 文档状态），用于 OCR 分栏副本。
    fn clone_tab_for_ocr(&self, slot: usize) -> Option<Tab> {
        let src = self.tabs.get(slot)?;
        let mut t = Tab::empty(src.fit);
        t.path = src.path.clone();
        t.siblings = src.siblings.clone();
        t.index = src.index;
        t.rot = src.rot;
        t.chan = src.chan;
        t.fit = src.fit;
        t.zoom = src.zoom;
        t.pan = src.pan;
        t.loaded = src.loaded.clone();
        t.stats = src.stats.clone();
        t.view = src.view.clone();
        t.error = src.error.clone();
        t.pdf = src.pdf.clone();
        t.pdf_page = src.pdf_page;
        t.pdf_scroll = src.pdf_scroll;
        t.pdf_bookmarks = src.pdf_bookmarks.clone();
        if let Some(st) = &src.pdf {
            let pages = st.pages;
            t.pdf_pages = src.pdf_pages.clone();
            if t.pdf_pages.len() != pages {
                t.pdf_pages = vec![None; pages];
            }
            t.pdf_pages_doc = st.id;
            t.thumbs = src.thumbs.clone();
            if t.thumbs.len() != pages {
                t.thumbs = vec![None; pages];
            }
            t.thumb_doc = st.id;
            t.pdf_text = src.pdf_text.clone();
            if t.pdf_text.len() != pages {
                t.pdf_text = vec![None; pages];
            }
            t.pdf_text_doc = st.id;
        }
        if let Some(loaded) = &src.loaded {
            t.tiled = loaded.tiled.as_ref().map(|s| TiledState::new(s.clone()));
        }
        Some(t)
    }

    /// 翻译时才开启分栏对照：把 OCR 覆盖层迁移到当前文件的副本标签，原文件一侧保持干净。
    fn ensure_translation_copy_for_ocr(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        let source_slot = self.active.min(self.tabs.len().saturating_sub(1));
        if self.split_on {
            return Some(source_slot);
        }
        if !matches!(&self.ocr_ui, OcrUi::Done { lines, .. } if !lines.is_empty()) {
            return None;
        }
        let copy = self.clone_tab_for_ocr(source_slot)?;
        let copy_uid = copy.uid;
        self.tabs.push(copy);
        let copy_slot = self.tabs.len() - 1;
        if let OcrUi::Done { tab_uid, .. } = &mut self.ocr_ui {
            *tab_uid = copy_uid;
        }
        self.ocr_sel = None;
        self.ocr_selecting = false;
        self.rebuild_ocr_overlay();
        self.split_on = true;
        self.split_focus = SplitSide::Right;
        self.split_other = source_slot;
        self.active = copy_slot;
        self.split_lock = true;
        self.dragging = false;
        self.drag_side = None;
        self.split_resizing = false;
        self.pdf_hover_text = false;
        self.reset_search_results();
        Some(copy_slot)
    }

    fn start_ocr_current(&mut self, cx: &mut Context<Self>) {
        if self.ocr_ui.is_running() {
            return;
        }
        let model_id = self
            .ocr_active
            .clone()
            .filter(|id| crate::ocr::is_installed(id))
            .or_else(crate::ocr::active_model);
        let Some(model_id) = model_id else {
            self.settings_open = true;
            self.show_toast("请先在设置中心下载并安装 OCR 模型插件".to_string(), cx);
            cx.notify();
            return;
        };
        if self.cur().loaded.is_none() && self.cur().pdf.is_none() {
            return;
        }
        self.settings_open = false;
        let slot = self.active.min(self.tabs.len().saturating_sub(1));
        let (tab_uid, ocr_path, label, job, ocr_page, ocr_rot) = {
            let tab = &self.tabs[slot];
            let label = if tab.pdf.is_some() {
                format!("{} · 第 {} 页", tab.name(), tab.pdf_page + 1)
            } else {
                tab.name()
            };
            let job = if let Some(st) = tab.pdf.as_ref() {
                OcrJob::Pdf {
                    state: st.clone(),
                    page: tab.pdf_page,
                    rot: tab.rot,
                }
            } else if let Some(path) = tab.path.clone() {
                OcrJob::Image {
                    path,
                    rot: tab.rot,
                }
            } else {
                return;
            };
            (
                tab.uid,
                tab.path.clone(),
                label,
                job,
                tab.pdf.as_ref().map(|_| tab.pdf_page),
                tab.rot,
            )
        };
        self.ocr_active = Some(model_id.clone());
        // 新一轮识别作废之前的覆盖层与翻译请求
        if let Some(c) = &self.ocr_translate_cancel {
            c.store(true, Ordering::SeqCst);
        }
        self.ocr_translate_cancel = None;
        self.ocr_translate_gen = self.ocr_translate_gen.wrapping_add(1);
        self.ocr_translating = false;
        self.ocr_show_translation = false;
        self.ocr_overlay_on = false;
        self.ocr_overlay = None;
        self.ocr_sel = None;
        self.ocr_selecting = false;
        self.ocr_gen = self.ocr_gen.wrapping_add(1);
        let gen = self.ocr_gen;
        self.ocr_ui = OcrUi::Running {
            label: label.clone(),
        };
        cx.notify();

        let shared = Arc::new(Mutex::new(None::<Result<crate::ocr::OcrResult, String>>));
        let shared_bg = shared.clone();
        let model_bg = model_id.clone();
        std::thread::spawn(move || {
            let res = match job {
                OcrJob::Pdf { state, page, rot } => {
                    let target_w = state.ocr_width_for(page);
                    state
                        .render_page_pixels_rot(page, target_w, rot, true)
                        .map_err(|e| format!("PDF 页面渲染失败：{e}"))
                        .and_then(|px| {
                            let mut rgb = Vec::with_capacity(px.width as usize * px.height as usize * 3);
                            for p in px.bgra.chunks_exact(4) {
                                let a = p[3] as u32;
                                if a == 255 {
                                    rgb.extend_from_slice(&[p[2], p[1], p[0]]);
                                } else {
                                    let inv = 255 - a;
                                    rgb.push(((p[2] as u32 * a + 255 * inv) / 255) as u8);
                                    rgb.push(((p[1] as u32 * a + 255 * inv) / 255) as u8);
                                    rgb.push(((p[0] as u32 * a + 255 * inv) / 255) as u8);
                                }
                            }
                            // 原生 PDF 有文本层：直接按文本层坐标覆盖，位置与字号都是精确的
                            if rot % 360 == 0 {
                                if let Some(res) =
                                    pdf_text_layer_result(&state, page, &rgb, px.width, px.height)
                                {
                                    return Ok(res);
                                }
                            }
                            crate::ocr::recognize_rgb(&rgb, px.width, px.height, &model_bg)
                        })
                }
                OcrJob::Image { path, rot } => viewer::render_thumbnail_rgba(&path, 3000)
                    .map_err(|e| format!("图片解码失败：{e}"))
                    .map(|img| rotate_rgba_clockwise(img, rot))
                    .and_then(|img| crate::ocr::recognize_rgba(&img, &model_bg)),
            };
            let mut s = shared_bg.lock().unwrap_or_else(|e| e.into_inner());
            *s = Some(res);
        });

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let done = {
                    let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                    s.clone()
                };
                let Some(result) = done else { continue };
                let mut stop = false;
                let res = this.update(cx, |this, cx| {
                    if this.ocr_gen != gen {
                        stop = true;
                        return;
                    }
                    this.ocr_ui = match result {
                        Ok(res) => {
                            let line_count = res.lines.len();
                            let default_target = if crate::translate::detect_language(&res.text) == "zh-CN" {
                                "en"
                            } else {
                                "zh-CN"
                            };
                            this.ocr_target = default_target.to_string();
                            this.ocr_show_translation = false;
                            this.ocr_overlay_on = !res.lines.is_empty();
                            this.ocr_overlay = Some(build_ocr_overlay(
                                tab_uid,
                                ocr_path.as_deref(),
                                ocr_page,
                                ocr_rot,
                                &res.lines,
                                None,
                                false,
                            ));
                            this.ocr_sel = None;
                            this.ocr_selecting = false;
                            if line_count > 0 {
                                let msg = if res.model_name.contains("文本层") {
                                    format!("该 PDF 自带文本层，已按原始位置覆盖 {line_count} 行")
                                } else {
                                    format!("识别到 {line_count} 行，已直接覆盖原文")
                                };
                                this.show_toast(msg, cx);
                            } else {
                                this.show_toast("未识别到文字".to_string(), cx);
                            }
                            OcrUi::Done {
                                label: label.clone(),
                                text: res.text,
                                lines: res.lines,
                                line_count,
                                elapsed_ms: res.elapsed_ms,
                                model: res.model_name,
                                tab_uid,
                                path: ocr_path.clone(),
                                page: ocr_page,
                                rot: ocr_rot,
                                translation: None,
                                translated_target: None,
                            }
                        }
                        Err(msg) => {
                            this.show_toast(format!("识别失败：{msg}"), cx);
                            OcrUi::Failed {
                                label: label.clone(),
                                msg,
                            }
                        }
                    };
                    cx.notify();
                    stop = true;
                });
                if res.is_err() || stop {
                    break;
                }
            }
        })
        .detach();
    }

    fn rebuild_ocr_overlay(&mut self) {
        let overlay = match &self.ocr_ui {
            OcrUi::Done {
                lines,
                translation,
                tab_uid,
                path,
                page,
                rot,
                ..
            } => Some(build_ocr_overlay(
                *tab_uid,
                path.as_deref(),
                *page,
                *rot,
                lines,
                translation.as_deref(),
                self.ocr_show_translation,
            )),
            _ => None,
        };
        self.ocr_overlay = overlay;
        self.ocr_sel = None;
        self.ocr_selecting = false;
    }

    /// 关闭 OCR 副本 / 清理覆盖与翻译状态
    fn reset_ocr_state(&mut self) {
        self.ocr_ui = OcrUi::Idle;
        self.ocr_gen = self.ocr_gen.wrapping_add(1);
        if let Some(c) = &self.ocr_translate_cancel {
            c.store(true, Ordering::SeqCst);
        }
        self.ocr_translate_cancel = None;
        self.ocr_translate_gen = self.ocr_translate_gen.wrapping_add(1);
        self.ocr_translating = false;
        self.ocr_show_translation = false;
        self.ocr_overlay_on = false;
        self.ocr_overlay = None;
        self.ocr_sel = None;
        self.ocr_selecting = false;
    }

    fn set_ocr_target(&mut self, target: &str, cx: &mut Context<Self>) {
        if self.ocr_translating || self.ocr_target == target {
            return;
        }
        let mut changed = false;
        self.ocr_target = target.to_string();
        if let OcrUi::Done {
            translation,
            translated_target,
            ..
        } = &mut self.ocr_ui
        {
            if translation.is_some() && translated_target.as_deref() != Some(target) {
                *translation = None;
                *translated_target = None;
                changed = true;
            }
        }
        if changed {
            self.ocr_show_translation = false;
        }
        self.rebuild_ocr_overlay();
        cx.notify();
    }

    fn toggle_ocr_text_mode(&mut self, cx: &mut Context<Self>) {
        if let OcrUi::Done {
            translation: Some(_),
            ..
        } = &self.ocr_ui
        {
            self.ocr_show_translation = !self.ocr_show_translation;
            self.rebuild_ocr_overlay();
            cx.notify();
        }
    }

    fn toggle_ocr_overlay(&mut self, cx: &mut Context<Self>) {
        if let OcrUi::Done { lines, .. } = &self.ocr_ui {
            if lines.is_empty() {
                self.show_toast("没有可覆盖的文字".to_string(), cx);
                return;
            }
            self.ocr_overlay_on = !self.ocr_overlay_on;
            cx.notify();
        }
    }

    fn translate_ocr_to(&mut self, target: &str, cx: &mut Context<Self>) {
        if self.ocr_translating {
            self.show_toast("正在翻译中…".to_string(), cx);
            return;
        }
        // 仅在翻译时开启分栏：左侧原文件、右侧带 OCR 覆盖层的副本，便于原文/译文对照
        if !self.split_on && self.ensure_translation_copy_for_ocr(cx).is_none() {
            return;
        }
        self.set_ocr_target(target, cx);
        self.start_ocr_translate(cx);
    }

    fn copy_ocr_text(&mut self, cx: &mut Context<Self>) {
        if let OcrUi::Done { text, translation, .. } = &self.ocr_ui {
            let shown = if self.ocr_show_translation {
                match translation {
                    Some(t) => {
                        let parts: Vec<&str> = t
                            .iter()
                            .filter(|s| !s.trim().is_empty())
                            .map(|s| s.as_str())
                            .collect();
                        if parts.is_empty() {
                            text.clone()
                        } else {
                            parts.join("\n")
                        }
                    }
                    None => text.clone(),
                }
            } else {
                text.clone()
            };
            cx.write_to_clipboard(ClipboardItem::new_string(shown));
            self.show_toast("已复制识别文字".to_string(), cx);
            cx.notify();
        }
    }

    fn start_ocr_translate(&mut self, cx: &mut Context<Self>) {
        if self.ocr_translating {
            return;
        }
        let lines_all: Vec<crate::ocr::OcrLine> = match &self.ocr_ui {
            OcrUi::Done { lines, .. } if !lines.is_empty() => lines.clone(),
            _ => return,
        };
        if lines_all.iter().all(|l| l.text.trim().is_empty()) {
            self.show_toast("没有可翻译的文字".to_string(), cx);
            return;
        }
        // 与覆盖层渲染共用同一套段落分组规则：同段多行合成一段送翻译，译文再整段重排回原段落区域
        let groups: Vec<Vec<usize>> = {
            let items: Vec<ParaItem> = lines_all
                .iter()
                .enumerate()
                .filter(|(_, l)| l.x1 > l.x0 && l.y1 > l.y0 && !l.text.trim().is_empty())
                .map(|(i, l)| ParaItem {
                    idx: i,
                    x0: l.x0,
                    y0: l.y0,
                    x1: l.x1,
                    y1: l.y1,
                    em: l.em,
                    text: &l.text,
                    fg: l.fg,
                    bg: l.bg,
                })
                .collect();
            group_ocr_paragraphs(&items)
                .into_iter()
                .map(|g| g.into_iter().map(|pos| items[pos].idx).collect())
                .collect()
        };
        let line_texts: Vec<String> = groups
            .iter()
            .map(|g| {
                let parts: Vec<&str> = g.iter().map(|&i| lines_all[i].text.as_str()).collect();
                join_para_lines(&parts)
            })
            .collect();
        if line_texts.iter().all(|t| t.trim().is_empty()) {
            self.show_toast("没有可翻译的文字".to_string(), cx);
            return;
        }
        let total_lines = lines_all.len();
        let target = self.ocr_target.clone();
        let src = crate::translate::detect_language(&line_texts.join("\n"));
        if src == target {
            self.show_toast(
                format!(
                    "原文已经是{}，请选择其他目标语言",
                    crate::translate::lang_label(&target)
                ),
                cx,
            );
            cx.notify();
            return;
        }
        if let Some(c) = &self.ocr_translate_cancel {
            c.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.ocr_translate_cancel = Some(cancel.clone());
        self.ocr_translate_gen = self.ocr_translate_gen.wrapping_add(1);
        let gen = self.ocr_translate_gen;
        self.ocr_translating = true;
        cx.notify();

        let shared = Arc::new(Mutex::new(
            None::<Result<crate::translate::TranslateOutcome, String>>,
        ));
        let shared_bg = shared.clone();
        let target_bg = target.clone();
        std::thread::spawn(move || {
            let res = crate::translate::translate_lines(&line_texts, &target_bg, &cancel);
            let mut s = shared_bg.lock().unwrap_or_else(|e| e.into_inner());
            *s = Some(res);
        });

        let target_ui = target.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let done = {
                    let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                    s.clone()
                };
                let Some(result) = done else { continue };
                let mut stop = false;
                let res = this.update(cx, |this, cx| {
                    if this.ocr_translate_gen != gen {
                        stop = true;
                        return;
                    }
                    this.ocr_translating = false;
                    this.ocr_translate_cancel = None;
                    match result {
                        Ok(outcome) => {
                            let failed = outcome.failed;
                            let new_lines = map_group_translations(&groups, total_lines, &outcome.lines);
                            let mut applied = false;
                            if let OcrUi::Done {
                                translation,
                                translated_target,
                                ..
                            } = &mut this.ocr_ui
                            {
                                *translation = Some(new_lines);
                                *translated_target = Some(target_ui.clone());
                                applied = true;
                            }
                            if applied {
                                this.ocr_show_translation = true;
                                this.ocr_overlay_on = true;
                                this.rebuild_ocr_overlay();
                                cx.notify();
                                if failed > 0 {
                                    this.show_toast(
                                        format!("翻译完成，{failed} 处失败已保留原文"),
                                        cx,
                                    );
                                } else {
                                    this.show_toast(
                                        format!(
                                            "已翻译为{}并覆盖原文",
                                            crate::translate::lang_label(&target_ui)
                                        ),
                                        cx,
                                    );
                                }
                            }
                        }
                        Err(msg) => {
                            this.show_toast(format!("翻译失败：{msg}"), cx);
                        }
                    }
                    cx.notify();
                    stop = true;
                });
                if res.is_err() || stop {
                    break;
                }
            }
        })
        .detach();
    }

    /// 打印当前内容：PDF 打印所选页（默认全部页），其他格式打印当前旋转 / 通道 / 帧
    fn print_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cur().loaded.is_none() {
            return;
        }
        let hwnd = crate::native_hwnd(window);
        let title = self.cur().name();
        let result: Result<bool, String> = if let Some(st) = self.cur().pdf.as_ref() {
            crate::print::print_pages(hwnd, &title, st.pages, |idx| {
                let w = st.print_width_for(idx);
                st.render_page(idx, w).map(|p| p.png)
            })
        } else {
            let tab = self.cur();
            let png_res: Result<Vec<u8>, String> = if let Some(anim) = tab.anim.as_ref() {
                if tab.rot == 0 && tab.chan == viewer::Channel::Rgb && !anim.pngs.is_empty() {
                    Ok(anim.pngs[tab.frame % anim.pngs.len()].clone())
                } else if let Some(path) = tab.path.as_ref() {
                    viewer::transform_png(path, tab.rot, tab.chan)
                } else {
                    Err("没有可打印的图片".to_string())
                }
            } else if let Some(path) = tab.path.as_ref() {
                viewer::transform_png(path, tab.rot, tab.chan)
            } else {
                Err("没有可打印的图片".to_string())
            };
            match png_res {
                Ok(png) => crate::print::print_pages(hwnd, &title, 1, |_| Ok(png.clone())),
                Err(e) => Err(e),
            }
        };
        match result {
            Ok(true) => self.show_toast("已发送到打印机".to_string(), cx),
            Ok(false) => {}
            Err(e) => self.show_toast(format!("打印失败：{e}"), cx),
        }
    }

    /// 动图此刻能不能直接播：旋转和通道分离只对首帧生效，一开就改成静态显示
    fn anim_can_play(t: &Tab) -> bool {
        t.anim.is_some() && t.rot == 0 && t.chan == viewer::Channel::Rgb
    }

    /// 现在是不是该自动往前跑（能播且没被用户暂停）
    fn anim_running(t: &Tab) -> bool {
        Self::anim_can_play(t) && !t.paused
    }

    /// 启动当前标签的播放循环（重复调用即重启，旧的靠代次自己退场）
    fn kick_anim(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let t = &mut self.tabs[slot];
        t.anim_gen = t.anim_gen.wrapping_add(1);
        let gen = t.anim_gen;
        if !Self::anim_running(t) {
            return;
        }
        let Some(a) = t.anim.as_ref() else { return };
        if !a.preloaded {
            return; // 由 render 预热完所有帧资源后再启动
        }
        if a.frames.len() < 2 {
            return;
        }
        // 从当前这一帧的延时开始等（暂停 / 跳帧后重启，不该按第 0 帧的时长算）
        let first = a
            .delays
            .get(t.frame % a.frames.len())
            .copied()
            .unwrap_or(std::time::Duration::from_millis(100));
        // 每帧的停留时长都不一样，所以每次醒来看这一帧的延时，再睡下一轮
        cx.spawn(async move |this, cx| {
            let mut wait = first;
            loop {
                cx.background_executor().timer(wait).await;
                match this.update(cx, |this, cx| this.tick_anim(slot, gen, cx)) {
                    Ok(Some(next)) => wait = next,
                    _ => return,
                }
            }
        })
        .detach();
    }

    /// 往前走一帧，返回下一帧要等多久；None 表示这个循环该结束了
    fn tick_anim(
        &mut self,
        slot: usize,
        gen: u64,
        cx: &mut Context<Self>,
    ) -> Option<std::time::Duration> {
        let t = self.tabs.get(slot)?;
        if t.anim_gen != gen || !Self::anim_running(t) {
            return None;
        }
        let n = t.anim.as_ref()?.frames.len();
        if n < 2 {
            return None;
        }
        let frame = (t.frame + 1) % n;
        let t = &mut self.tabs[slot];
        t.frame = frame;
        let next = t
            .anim
            .as_ref()
            .and_then(|a| a.delays.get(frame).copied())
            .unwrap_or(std::time::Duration::from_millis(100));
        cx.notify();
        Some(next)
    }

    /// 点下面的小圆点跳帧
    fn set_frame(&mut self, i: usize, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let Some(a) = self.tabs[slot].anim.as_ref() else {
            return;
        };
        let n = a.frames.len();
        if n == 0 {
            return;
        }
        self.tabs[slot].frame = i % n;
        cx.notify();
        // 计时器按新帧的延时重新起算（暂停中则只是把旧循环作废）
        self.kick_anim(cx);
    }

    /// 播放 / 暂停：暂停只是停掉自动推进，当前帧还留在画面上
    fn toggle_anim_play(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let t = &mut self.tabs[slot];
        if !Self::anim_can_play(t) {
            return;
        }
        t.paused = !t.paused;
        cx.notify();
        self.kick_anim(cx);
    }

    /// 上一帧 / 下一帧（首尾循环），暂停中也能点，按完仍停在当前状态
    fn step_anim_frame(&mut self, delta: i32, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        let Some(a) = self.tabs[slot].anim.as_ref() else {
            return;
        };
        let n = a.frames.len() as i32;
        if n == 0 {
            return;
        }
        let cur = self.tabs[slot].frame as i32;
        self.tabs[slot].frame = (cur + delta).rem_euclid(n) as usize;
        cx.notify();
        self.kick_anim(cx);
    }

    /// 发起（或复用）后台线程上的「旋转 + 通道」变换。
    ///
    /// 解码 / 转 ICC / 变通道 / 旋转 / 编 PNG 全是纯计算，丢给后台线程；
    /// 算完回到 UI 线程再包成 `Image` 写进 `tab.view`。代次对不上（用户又转了）就直接丢掉。
    fn kick_transform(&mut self, slot: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(slot) else {
            return;
        };
        let Some(path) = tab.path.clone() else {
            return;
        };
        let (rot, chan) = (tab.rot, tab.chan);

        // 大图分块模式：旋转 / 通道变换在视口解码器里完成，不走整图解码
        if tab.loaded.as_ref().is_some_and(|l| l.tiled.is_some()) {
            tab.view = None;
            tab.view_req = None;
            tab.view_gen = tab.view_gen.wrapping_add(1);
            return;
        }

        // 回到未处理状态：作废在途请求，直接用原图
        if rot == 0 && chan == viewer::Channel::Rgb {
            tab.view = None;
            tab.view_req = None;
            tab.view_gen = tab.view_gen.wrapping_add(1);
            return;
        }
        // 已经有现成的（含上次失败后落盘的兜底图），不用再算
        if let Some((r, c, _)) = &tab.view {
            if *r == rot && *c == chan {
                tab.view_req = None;
                tab.view_gen = tab.view_gen.wrapping_add(1);
                return;
            }
        }
        // 同一份请求还在路上，等它回来就行
        if tab.view_req == Some((rot, chan)) {
            return;
        }
        tab.view_req = Some((rot, chan));
        tab.view_gen = tab.view_gen.wrapping_add(1);
        let gen = tab.view_gen;

        cx.spawn(async move |this, cx| {
            let png = cx
                .background_executor()
                .spawn(async move { viewer::transform_png(&path, rot, chan) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.get_mut(slot) else {
                    return;
                };
                if tab.view_gen != gen {
                    return; // 用户又改了角度 / 通道，这份结果已经过期
                }
                tab.view_req = None;
                match png {
                    Ok(bytes) => {
                        let im = Arc::new(Image::from_bytes(gpui::ImageFormat::Png, bytes));
                        tab.view = Some((rot, chan, im));
                    }
                    Err(_) => {
                        // 转不了（如矢量图）就把原图记为这一档的结果，免得每帧重试
                        if let Some(im) = tab.loaded.as_ref().map(|l| l.image.clone()) {
                            tab.view = Some((rot, chan, im));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 当前要画的那张图。没有旋转 / 通道变化时直接用原图；有变化时用缓存，
    /// 缓存没命中就发起后台任务、先拿旧结果（或原图）顶着——渲染线程绝不在这里算像素。
    fn view_img(&mut self, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        let slot = self.active.min(self.tabs.len() - 1);
        let t = &self.tabs[slot];
        let base = t.loaded.as_ref()?.image.clone();
        // 大图分块模式：占位图不参与旋转 / 通道整图变换
        if t.loaded.as_ref().is_some_and(|l| l.tiled.is_some()) {
            return Some(base);
        }
        let (rot, chan) = (t.rot, t.chan);
        if rot == 0 && chan == viewer::Channel::Rgb {
            return Some(base);
        }
        if let Some((r, c, im)) = &t.view {
            if *r == rot && *c == chan {
                return Some(im.clone());
            }
        }
        let stale = self.tabs[slot].view.as_ref().map(|(_, _, im)| im.clone());
        self.kick_transform(slot, cx);
        Some(stale.unwrap_or(base))
    }

    /// PDF 视图旋转：清掉旧方向的所有页面缓存，按新方向重新矢量渲染当前页
    fn rotate_pdf_view(&mut self, slot: usize, new_rot: u16, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(slot) else { return };
        if tab.pdf.is_none() {
            return;
        }
        let new_rot = (((new_rot % 360) + 360) % 360) as u16;
        if tab.rot == new_rot {
            return;
        }
        let pages = tab.pdf.as_ref().map(|p| p.pages).unwrap_or(0);
        let page = tab.pdf_page;
        tab.rot = new_rot;
        tab.fit = true;
        tab.zoom = 1.0;
        tab.pan = point(px(0.), px(0.));
        tab.pdf_scroll = 0.0;
        Self::cancel_pdf_page_batch(tab);
        if let Some(c) = tab.pdf_crop_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        tab.pdf_crops.clear();
        tab.pdf_crop_keys = None;
        tab.pdf_crop_gen = tab.pdf_crop_gen.wrapping_add(1);
        tab.pdf_pages = vec![None; pages];
        tab.pdf_pages_gen = tab.pdf_pages_gen.wrapping_add(1);
        self.pdf_sel = None;
        self.pdf_selecting = false;
        self.pdf_hover_text = false;
        if let Err(e) = self.load_pdf_page_into_loaded(slot, page) {
            self.show_toast(format!("旋转后渲染失败：{e}"), cx);
        }
        cx.notify();
    }

    /// 顺时针旋转（delta 用 ±90 / +180），旋转后回到适应状态
    fn rotate_by(&mut self, delta: i32, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        if self.tabs[slot].pdf.is_some() {
            let next = (i32::from(self.tabs[slot].rot) + delta).rem_euclid(360) as u16;
            self.rotate_pdf_view(slot, next, cx);
            return;
        }
        {
            let t = &mut self.tabs[slot];
            t.rot = ((i32::from(t.rot) + delta).rem_euclid(360)) as u16;
            t.view = None;
            t.fit = true;
            t.pan = point(px(0.), px(0.));
        }
        cx.notify();
        self.kick_anim(cx);
        self.kick_transform(slot, cx);
    }

    fn set_rot(&mut self, rot: u16, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        if self.tabs[slot].pdf.is_some() {
            self.rotate_pdf_view(slot, rot % 360, cx);
            return;
        }
        {
            let t = &mut self.tabs[slot];
            t.rot = (i32::from(rot) % 360) as u16;
            t.view = None;
            t.fit = true;
            t.pan = point(px(0.), px(0.));
        }
        cx.notify();
        self.kick_anim(cx);
        self.kick_transform(slot, cx);
    }

    fn set_channel(&mut self, chan: viewer::Channel, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        {
            let t = &mut self.tabs[slot];
            t.chan = chan;
            t.view = None;
        }
        cx.notify();
        self.kick_anim(cx);
        self.kick_transform(slot, cx);
    }

    /// 启动参数 / 多选 / 已有实例转发：按当前打开方式处理一批文件
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        match self.open_mode {
            OpenMode::Tabs => {
                for (i, p) in paths.into_iter().enumerate() {
                    let empty_active = self.cur().path.is_none() && !self.cur().loading;
                    if i == 0 && empty_active {
                        self.open_path(p, cx);
                    } else {
                        let fit = self.default_fit;
                        self.tabs.push(Tab::empty(fit));
                        let slot = self.tabs.len() - 1;
                        self.active = slot;
                        self.load_into(slot, p, cx);
                    }
                }
                cx.notify();
                self.kick_anim(cx);
            }
            OpenMode::Windows => {
                for (i, p) in paths.into_iter().enumerate() {
                    let empty_active = self.cur().path.is_none() && !self.cur().loading;
                    if i == 0 && empty_active {
                        self.open_path(p, cx);
                    } else {
                        self.new_window(p, cx);
                    }
                }
            }
        }
    }

    /// 接收来自已有实例转发的文件路径（命名管道服务端线程 → UI 定时轮询）
    pub fn attach_ipc(
        &mut self,
        rx: Receiver<Vec<PathBuf>>,
        hwnd: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let rx = Arc::new(std::sync::Mutex::new(rx));
        cx.spawn(async move |this, cx| loop {
            let msg = rx.lock().unwrap().try_recv();
            match msg {
                Ok(paths) => {
                    let _ = this.update(cx, |this, cx| {
                        this.open_paths(paths, cx);
                        // 旧窗口可能被最小化或压在后台：收到新文件后恢复并带到前台，
                        // 否则用户看不到刚打开的图片，只能再点一次任务栏图标。
                        if let Some(hwnd) = hwnd {
                            crate::restore_and_focus_window(hwnd);
                        }
                    });
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    cx.background_executor().timer(Duration::from_millis(150)).await;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        })
        .detach();
    }

    /// 启动参数用：直接填当前标签
    pub fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len() - 1);
        self.load_into(slot, path, cx);
        self.demo_fill_tabs(cx);
    }

    /// 记录窗口位置 / 尺寸 / 最大化状态（变化时由 observe_window_bounds 触发）
    fn save_window_state(&mut self, window: &Window) {
        let (b, maximized) = match window.window_bounds() {
            gpui::WindowBounds::Windowed(b) => (b, false),
            gpui::WindowBounds::Maximized(b) => (b, true),
            gpui::WindowBounds::Fullscreen(b) => (b, true),
        };
        let state = crate::settings::WindowState {
            maximized,
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            w: f32::from(b.size.width),
            h: f32::from(b.size.height),
        };
        crate::settings::save_window_state(state);
    }

    /// 自测钩子：OC_DEMO=1 时把同目录其余图片也铺成标签，便于验证标签栏
    fn demo_fill_tabs(&mut self, cx: &mut Context<Self>) {
        if std::env::var("OC_DEMO").is_err() {
            return;
        }
        let list = self.tabs[0].siblings.clone();
        for (i, p) in list.into_iter().skip(1).enumerate() {
            let fit = self.default_fit;
            self.tabs.push(Tab::empty(fit));
            self.load_into(i + 1, p, cx);
        }
        if self.tabs.len() > 1 {
            self.active = 1;
        }
        cx.notify();
        self.kick_anim(cx);
    }

    /// 用户主动打开（对话框 / 拖放）：按设置决定新标签还是新窗口
    fn open_external(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match self.open_mode {
            OpenMode::Windows => self.new_window(path, cx),
            OpenMode::Tabs => {
                if self.cur().path.is_none() {
                    self.load_into(self.active, path, cx);
                } else {
                    let fit = self.default_fit;
                    self.tabs.push(Tab::empty(fit));
                    let slot = self.tabs.len() - 1;
                    self.active = slot;
                    self.load_into(slot, path, cx);
                }
            }
        }
    }

    fn new_window(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let opts = crate::window_options(cx);
        let prefs = (
            self.mode,
            self.open_mode,
            self.default_fit,
            self.info_open,
            self.wheel_zoom,
            self.zoom_mod,
        );
        let opened = cx.open_window(opts, move |window, cx| {
            crate::set_window_icon(window);
            let p = path.clone();
            let (mode, open_mode, default_fit, info_open, wheel_zoom, zoom_mod) = prefs;
            cx.new(|cx| {
                let mut view = Velo::with_path(p, cx);
                // 新窗口继承当前的外观与行为偏好
                view.mode = mode;
                view.open_mode = open_mode;
                view.default_fit = default_fit;
                view.info_open = info_open;
                view.wheel_zoom = wheel_zoom;
                view.zoom_mod = zoom_mod;
                view.tabs[0].fit = default_fit;
                view
            })
        });
        opened.detach();
    }

    fn close_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        self.clear_prefetches(cx);
        let removed_uid = self.tabs.get(i).map(|t| t.uid);
        let removed_images = if self.tabs.is_empty() {
            Vec::new()
        } else if self.tabs.len() <= 1 {
            Self::tab_images(&self.tabs[0])
        } else {
            Self::tab_images(&self.tabs[i.min(self.tabs.len() - 1)])
        };
        if self.tabs.len() <= 1 {
            let fit = self.default_fit;
            self.tabs = vec![Tab::empty(fit)];
            self.active = 0;
            self.split_other = 0;
            self.split_on = false;
            self.split_focus = SplitSide::Left;
            self.drag_side = None;
            self.dragging = false;
        } else {
            if let Some(c) = self.tabs.get(i).and_then(|t| t.pdf_pages_cancel.as_ref()) {
                c.store(true, Ordering::Relaxed);
            }
            self.tabs.remove(i);
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len() - 1;
            } else if self.active > i {
                self.active -= 1;
            }
            if self.split_other > i {
                self.split_other -= 1;
            } else if self.split_other == i {
                self.split_other = if i < self.tabs.len() {
                    i
                } else {
                    self.tabs.len() - 1
                };
            }
            if self.split_other >= self.tabs.len() {
                self.split_other = self.tabs.len() - 1;
            }
        }
        if self
            .ocr_overlay
            .as_ref()
            .is_some_and(|o| Some(o.tab_uid) == removed_uid)
        {
            self.reset_ocr_state();
        }
        let keep = self.keep_image_ids_excluding(None, &[]);
        self.release_images_except(removed_images, &keep, cx);
        self.reset_search_results();
        cx.notify();
        // 切到的可能是另一张动图
        self.kick_anim(cx);
    }

    /// 当前分栏两侧各自对应的标签下标
    fn split_slot(&self, side: SplitSide) -> usize {
        let focused = match self.split_focus {
            SplitSide::Left => SplitSide::Left,
            SplitSide::Right => SplitSide::Right,
        };
        if side == focused {
            self.active.min(self.tabs.len().saturating_sub(1))
        } else {
            self.split_other.min(self.tabs.len().saturating_sub(1))
        }
    }

    /// 分栏时标签栏把左右两个文件合成一个分栏标签，需要把标签下标映射成实际子元素下标
    fn tab_scroll_index(&self, tab_idx: usize) -> usize {
        if self.split_on && self.tabs.len() > 1 {
            let li = self.split_slot(SplitSide::Left);
            let ri = self.split_slot(SplitSide::Right);
            if li != ri {
                let pos = li.min(ri);
                if tab_idx == li || tab_idx == ri {
                    return pos;
                }
                if tab_idx > pos && tab_idx > li.max(ri) {
                    return tab_idx.saturating_sub(1);
                }
            }
        }
        tab_idx
    }

    fn swap_split_focus(&mut self) {
        std::mem::swap(&mut self.active, &mut self.split_other);
        self.split_focus = self.split_focus.other();
        self.page_input = None;
        self.pdf_selecting = false;
        self.pdf_sel = None;
        self.pdf_hover_text = false;
        self.reset_search_results();
        self.kick_anim_from_ctx();
    }

    fn kick_anim_from_ctx(&mut self) {
        // 切换标签后动图需要重新开播；这里只清掉拖动状态，具体由调用方 notify 后渲染驱动
        self.dragging = false;
        self.drag_side = None;
    }

    fn focus_split_side(&mut self, side: SplitSide, cx: &mut Context<Self>) {
        if !self.split_on || self.split_focus == side {
            return;
        }
        self.swap_split_focus();
        cx.notify();
        self.kick_anim(cx);
    }

    /// 点击标签：单视图直接切换；分栏模式下作用在聚焦侧
    fn select_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        if self.split_on {
            if i == self.split_other {
                self.swap_split_focus();
            } else {
                self.active = i;
                self.reset_search_results();
            }
        } else {
            self.active = i;
            self.reset_search_results();
        }
        self.page_input = None;
        self.dragging = false;
        self.drag_side = None;
        self.pdf_hover_text = false;
        let scroll_idx = self.tab_scroll_index(self.active);
        self.tab_scroll.scroll_to_item(scroll_idx);
        cx.notify();
        self.kick_anim(cx);
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab 循环切换标签
    fn cycle_tab(&mut self, dir: isize, cx: &mut Context<Self>) {
        let n = self.tabs.len();
        if n <= 1 {
            return;
        }
        let next = (((self.active as isize + dir) % n as isize) + n as isize) % n as isize;
        self.select_tab(next as usize, cx);
    }

    fn toggle_split(&mut self, cx: &mut Context<Self>) {
        if self.split_on {
            self.split_on = false;
            self.split_focus = SplitSide::Left;
            self.dragging = false;
            self.drag_side = None;
            // 从分栏回到单视图时，把聚焦标签的 PDF 当前页同步回 loaded（适应视图下显示用）
            let slot = self.active.min(self.tabs.len().saturating_sub(1));
            if self.tabs.get(slot).is_some_and(|t| t.pdf.is_some()) {
                let page = self.tabs[slot].pdf_page;
                let _ = self.load_pdf_page_into_loaded(slot, page);
            }
        } else {
            if self.tabs.is_empty() {
                return;
            }
            if self.cur().edit.is_some() {
                self.show_toast("请先退出编辑模式再开启分栏".to_string(), cx);
                return;
            }
            self.split_on = true;
            self.split_focus = SplitSide::Left;
            self.split_lock = true; // 进入分栏默认锁定两侧同步
            let n = self.tabs.len();
            let active = self.active.min(n.saturating_sub(1));
            // 默认挑另一份已经打开的文件；只有一份文件时两侧显示同一份
            let mut other = active;
            for step in 1..n {
                let j = (active + step) % n;
                if self.tabs[j].path.is_some() {
                    other = j;
                    break;
                }
            }
            self.split_other = other;
            self.dragging = false;
            self.drag_side = None;
            self.split_resizing = false;
            self.pdf_hover_text = false;
            self.reset_search_results();
        }
        cx.notify();
        self.kick_anim(cx);
    }

    fn toggle_split_lock(&mut self, cx: &mut Context<Self>) {
        self.split_lock = !self.split_lock;
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.cur().edit.is_some() {
            self.show_toast("正在编辑图片，请先保存或退出编辑再切换图片".to_string(), cx);
            return;
        }
        let slot = self.active.min(self.tabs.len() - 1);
        let path = {
            let tab = &self.tabs[slot];
            if tab.siblings.len() <= 1 {
                return;
            }
            let n = tab.siblings.len() as isize;
            let next = (((tab.index as isize + delta) % n) + n) % n;
            tab.siblings[next as usize].clone()
        };
        if self.tabs[slot].path.as_deref() == Some(path.as_path()) {
            return;
        }
        // 统一走后台载入流程：重置旋转 / 通道、重新算统计，不阻塞界面
        self.load_into(slot, path, cx);
    }

    fn set_zoom(&mut self, z: f32, cx: &mut Context<Self>) {
        let tab = self.cur_mut();
        tab.fit = false;
        tab.zoom = ((z * 100.0).round() / 100.0).clamp(0.05, 40.0);
        cx.notify();
    }

    /// 点击画布 / 其他区域时让搜索框与页码输入框失焦
    fn blur_inputs(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.search_focused {
            self.search_focused = false;
            changed = true;
        }
        if self.page_input.is_some() {
            self.page_input = None;
            changed = true;
        }
        if self.context_menu.is_some() {
            self.context_menu = None;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn stage_side_offset(&self) -> f32 {
        if self.cur().pdf.is_some() && self.pdf_sidebar_open {
            crate::PDF_SIDEBAR_W
        } else {
            0.0
        }
    }

    /// 鼠标位置（指定分栏槽位与视口尺寸下的局部坐标）→ 对应的 PDF 页与页面归一化坐标
    fn pdf_point_to_page_at(
        &self,
        slot: usize,
        sw: f32,
        sh: f32,
        lx: f32,
        ly: f32,
    ) -> Option<(usize, f32, f32)> {
        let tab = self.tabs.get(slot)?;
        let st = tab.pdf.as_ref()?;
        if st.pages == 0 {
            return None;
        }
        let (sw, sh) = (sw.max(1.0), sh.max(1.0));
        if tab.fit {
            let page = tab.pdf_page.min(st.pages - 1);
            let (dw, dh) = st.display_size_for_rot(page, tab.rot);
            let (dw, dh) = (dw as f32, dh as f32);
            let fs = fit_scale(sw, sh, dw, dh);
            let disp_w = (dw * fs).max(1.0);
            let disp_h = (dh * fs).max(1.0);
            let left = (sw - disp_w) / 2.0 + f32::from(tab.pan.x);
            let top = (sh - disp_h) / 2.0 + f32::from(tab.pan.y);
            let nx = ((lx - left) / disp_w).clamp(-0.02, 1.02);
            let ny = ((ly - top) / disp_h).clamp(-0.02, 1.02);
            let (ox, oy) = pdf_point_orig(nx, ny, tab.rot);
            return Some((page, ox, oy));
        }
        let (boxes, _total) = pdf_cont_layout(&st.page_sizes, tab.zoom, sw, sh, tab.rot);
        if boxes.is_empty() {
            return None;
        }
        let content_y = tab.pdf_scroll + ly;
        let mut best = 0usize;
        let mut best_dist = f32::MAX;
        let mut found = false;
        for (i, b) in boxes.iter().enumerate() {
            if content_y >= b.0 && content_y <= b.0 + b.2 {
                best = i;
                found = true;
                break;
            }
            let d = if content_y < b.0 {
                b.0 - content_y
            } else {
                content_y - (b.0 + b.2)
            };
            if d < best_dist {
                best_dist = d;
                best = i;
            }
        }
        if !found && best_dist > 200.0 {
            // 离页面太远也照样取最近的页，方便拖选到边缘
        }
        let b = boxes[best];
        let left = (sw - b.1) / 2.0 + f32::from(tab.pan.x);
        let nx = ((lx - left) / b.1.max(1.0)).clamp(-0.05, 1.05);
        let ny = ((content_y - b.0) / b.2.max(1.0)).clamp(-0.05, 1.05);
        let (ox, oy) = pdf_point_orig(nx, ny, tab.rot);
        Some((best, ox, oy))
    }

    fn pdf_char_at(
        &self,
        slot: usize,
        page: usize,
        nx: f32,
        ny: f32,
        allow_far: bool,
    ) -> Option<usize> {
        let tab = self.tabs.get(slot)?;
        let chars = tab.pdf_text.get(page)?.as_ref()?;
        let mut best: Option<usize> = None;
        let mut best_d = f32::MAX;
        for (i, c) in chars.iter().enumerate() {
            let r = c.rect;
            // 起始选择 / 悬停必须真正落在字符框附近；之前 5% 页宽的超大容差会让整页空白
            // 都被当成文字，导致左键无法在页面上拖动。
            if nx >= r[0] - 0.002
                && nx <= r[2] + 0.002
                && ny >= r[1] - 0.002
                && ny <= r[3] + 0.002
            {
                return Some(i);
            }
            let dx = if nx < r[0] {
                r[0] - nx
            } else if nx > r[2] {
                nx - r[2]
            } else {
                0.0
            };
            let dy = if ny < r[1] {
                r[1] - ny
            } else if ny > r[3] {
                ny - r[3]
            } else {
                0.0
            };
            let d = dx * dx + dy * dy;
            if d < best_d {
                best_d = d;
                best = Some(i);
            }
        }
        if allow_far && best_d <= 0.0025 {
            best
        } else {
            None
        }
    }

    fn image_point_norm_at(
        &self,
        slot: usize,
        sw: f32,
        sh: f32,
        lx: f32,
        ly: f32,
    ) -> Option<(f32, f32)> {
        let tab = self.tabs.get(slot)?;
        if tab.pdf.is_some() || sw <= 0.0 || sh <= 0.0 {
            return None;
        }
        let (iw, ih) = tab.dims();
        if iw <= 0.0 || ih <= 0.0 {
            return None;
        }
        let (vw, vh) = if tab.rot == 90 || tab.rot == 270 {
            (ih, iw)
        } else {
            (iw, ih)
        };
        let base = if tab.fit {
            fit_scale(sw, sh, vw, vh)
        } else {
            tab.zoom
        };
        let dw = (vw * base).max(1.0);
        let dh = (vh * base).max(1.0);
        let left = (sw - dw) / 2.0 + f32::from(tab.pan.x);
        let top = (sh - dh) / 2.0 + f32::from(tab.pan.y);
        if lx < left || lx > left + dw || ly < top || ly > top + dh {
            return None;
        }
        Some(((lx - left) / dw, (ly - top) / dh))
    }

    /// 当前标签/路径/旋转匹配的 OCR 覆盖层（不判断页码）
    fn ocr_overlay_for_slot(&self, slot: usize) -> Option<OcrOverlaySnap> {
        if !self.ocr_overlay_on {
            return None;
        }
        let ov = self.ocr_overlay.as_ref()?;
        let tab = self.tabs.get(slot)?;
        if ov.tab_uid != tab.uid || ov.path != tab.path || ov.rot != tab.rot {
            return None;
        }
        Some(ov.clone())
    }

    fn ocr_overlay_hit_at(
        &self,
        slot: usize,
        sw: f32,
        sh: f32,
        lx: f32,
        ly: f32,
    ) -> Option<(OcrOverlaySnap, f32, f32)> {
        let ov = self.ocr_overlay_for_slot(slot)?;
        if self.tabs.get(slot)?.pdf.is_some() {
            let (page, nx, ny) = self.pdf_point_to_page_at(slot, sw, sh, lx, ly)?;
            if ov.page != Some(page) {
                return None;
            }
            Some((ov, nx, ny))
        } else {
            if ov.page.is_some() {
                return None;
            }
            let (nx, ny) = self.image_point_norm_at(slot, sw, sh, lx, ly)?;
            Some((ov, nx, ny))
        }
    }

    fn ocr_selection_start(
        &mut self,
        slot: usize,
        sw: f32,
        sh: f32,
        lx: f32,
        ly: f32,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ocr_selecting = false;
        let Some((ov, nx, ny)) = self.ocr_overlay_hit_at(slot, sw, sh, lx, ly) else {
            return false;
        };
        let Some(idx) = ocr_char_at_norm(&ov, nx, ny, false) else {
            self.ocr_sel = None;
            cx.notify();
            return false;
        };
        let page = ov.page.unwrap_or(0);
        self.pdf_sel = None;
        self.pdf_selecting = false;
        self.ocr_sel = Some(PdfSelection {
            anchor: PdfPos { page, idx },
            focus: PdfPos { page, idx },
        });
        self.ocr_selecting = true;
        self.dragging = false;
        self.drag_side = None;
        cx.notify();
        true
    }

    fn ocr_selection_extend(
        &mut self,
        slot: usize,
        sw: f32,
        sh: f32,
        lx: f32,
        ly: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.ocr_selecting {
            return;
        }
        let Some((ov, nx, ny)) = self.ocr_overlay_hit_at(slot, sw, sh, lx, ly) else {
            return;
        };
        let Some(idx) = ocr_char_at_norm(&ov, nx, ny, true) else {
            return;
        };
        let page = ov.page.unwrap_or(0);
        if let Some(sel) = self.ocr_sel.as_mut() {
            let p = PdfPos { page, idx };
            if sel.focus != p {
                sel.focus = p;
                cx.notify();
            }
        }
    }

    fn ocr_selection_text(&self) -> String {
        let Some(ov) = self.ocr_overlay.as_ref() else {
            return String::new();
        };
        let Some(sel) = self.ocr_sel else {
            return String::new();
        };
        let tab = self.cur();
        if !self.ocr_overlay_on || ov.tab_uid != tab.uid || ov.path != tab.path {
            return String::new();
        }
        if sel.anchor.page != ov.page.unwrap_or(0) {
            return String::new();
        }
        let a = sel.anchor.idx.min(sel.focus.idx);
        let b = sel.anchor.idx.max(sel.focus.idx);
        let chars = ocr_sel_chars(ov);
        if chars.is_empty() || a >= chars.len() {
            return String::new();
        }
        let b = b.min(chars.len() - 1);
        let mut out = String::new();
        let mut prev_line: Option<usize> = None;
        for c in &chars[a..=b] {
            if let Some(pl) = prev_line {
                if c.line != pl {
                    out.push('\n');
                }
            }
            out.push(c.ch);
            prev_line = Some(c.line);
        }
        out
    }

    fn ocr_sel_rects_for_page(&self, ov: &OcrOverlaySnap) -> Vec<[f32; 4]> {
        let Some(sel) = self.ocr_sel else {
            return Vec::new();
        };
        if sel.anchor.page != ov.page.unwrap_or(0) {
            return Vec::new();
        }
        ocr_selection_rects(ov, &sel)
    }

    fn pdf_selection_start(
        &mut self,
        slot: usize,
        sw: f32,
        sh: f32,
        lx: f32,
        ly: f32,
        cx: &mut Context<Self>,
    ) -> bool {
        self.pdf_selecting = false;
        self.ocr_sel = None;
        self.ocr_selecting = false;
        let Some((page, nx, ny)) = self.pdf_point_to_page_at(slot, sw, sh, lx, ly) else {
            self.pdf_sel = None;
            cx.notify();
            return false;
        };
        let started = if let Some(idx) = self.pdf_char_at(slot, page, nx, ny, false) {
            let p = PdfPos { page, idx };
            self.pdf_sel = Some(PdfSelection { anchor: p, focus: p });
            self.pdf_selecting = true;
            true
        } else {
            self.pdf_sel = None;
            false
        };
        cx.notify();
        started
    }

    fn pdf_selection_extend(
        &mut self,
        slot: usize,
        sw: f32,
        sh: f32,
        lx: f32,
        ly: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.pdf_selecting {
            return;
        }
        let Some((page, nx, ny)) = self.pdf_point_to_page_at(slot, sw, sh, lx, ly) else {
            return;
        };
        let Some(idx) = self.pdf_char_at(slot, page, nx, ny, true) else {
            return;
        };
        if let Some(sel) = self.pdf_sel.as_mut() {
            let p = PdfPos { page, idx };
            if sel.focus != p {
                sel.focus = p;
                cx.notify();
            }
        }
    }

    fn pdf_selection_bounds(&self) -> Option<(PdfPos, PdfPos)> {
        let sel = self.pdf_sel?;
        if sel.anchor <= sel.focus {
            Some((sel.anchor, sel.focus))
        } else {
            Some((sel.focus, sel.anchor))
        }
    }

    fn pdf_selection_text(&self) -> String {
        let Some((start, end)) = self.pdf_selection_bounds() else {
            return String::new();
        };
        let tab = self.cur();
        let mut out = String::new();
        for page in start.page..=end.page {
            let Some(chars) = tab.pdf_text.get(page).and_then(|c| c.as_ref()) else {
                continue;
            };
            if chars.is_empty() {
                continue;
            }
            let a = if page == start.page { start.idx.min(chars.len() - 1) } else { 0 };
            let b = if page == end.page { end.idx.min(chars.len() - 1) } else { chars.len() - 1 };
            if a > b {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            let mut prev_line: Option<usize> = None;
            for i in a..=b {
                let c = &chars[i];
                if let Some(pl) = prev_line {
                    if c.line != pl {
                        out.push('\n');
                    }
                }
                out.push(c.ch);
                prev_line = Some(c.line);
            }
        }
        out
    }

    /// 指定页上选区覆盖的合并高亮矩形（页面归一化坐标）
    fn pdf_sel_rects_for_page(&self, page: usize) -> Vec<[f32; 4]> {
        let Some((start, end)) = self.pdf_selection_bounds() else {
            return Vec::new();
        };
        if page < start.page || page > end.page {
            return Vec::new();
        }
        let tab = self.cur();
        let Some(chars) = tab.pdf_text.get(page).and_then(|c| c.as_ref()) else {
            return Vec::new();
        };
        if chars.is_empty() {
            return Vec::new();
        }
        let a = if page == start.page { start.idx.min(chars.len() - 1) } else { 0 };
        let b = if page == end.page { end.idx.min(chars.len() - 1) } else { chars.len() - 1 };
        if a > b {
            return Vec::new();
        }
        let mut rects: Vec<[f32; 4]> = Vec::new();
        let mut cur: Option<(usize, [f32; 4])> = None;
        for i in a..=b {
            let c = &chars[i];
            let r = c.rect;
            if let Some((line, cr)) = cur {
                // 同一行且水平紧邻的字符合并成一个高亮块，避免成百上千个 div
                if c.line == line && r[0] <= cr[2] + 0.045 && r[0] >= cr[0] - 0.02 {
                    let merged = [cr[0], cr[1].min(r[1]), cr[2].max(r[2]), cr[3].max(r[3])];
                    cur = Some((line, merged));
                    continue;
                }
                rects.push(cr);
            }
            cur = Some((c.line, r));
        }
        if let Some((_, cr)) = cur {
            rects.push(cr);
        }
        rects
            .into_iter()
            .map(|r| pdf_rect_display(r, tab.rot))
            .collect()
    }

    fn copy_pdf_selection(&mut self, cx: &mut Context<Self>) {
        let ocr_text = self.ocr_selection_text();
        if !ocr_text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(ocr_text));
            self.show_toast("已复制选中文字".to_string(), cx);
            return;
        }
        let text = self.pdf_selection_text();
        if text.is_empty() {
            self.show_toast("请先在页面上按住左键拖动选择文本".to_string(), cx);
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.show_toast("已复制选中文本".to_string(), cx);
    }

    fn select_all_pdf_text(&mut self, cx: &mut Context<Self>) {
        let slot = self.active.min(self.tabs.len().saturating_sub(1));
        if let Some(ov) = self.ocr_overlay_for_slot(slot) {
            let applies = if self.tabs[slot].pdf.is_some() {
                ov.page == Some(self.tabs[slot].pdf_page)
            } else {
                ov.page.is_none()
            };
            if applies {
                let chars = ocr_sel_chars(&ov);
                if !chars.is_empty() {
                    let page = ov.page.unwrap_or(0);
                    self.ocr_sel = Some(PdfSelection {
                        anchor: PdfPos { page, idx: 0 },
                        focus: PdfPos { page, idx: chars.len() - 1 },
                    });
                    self.pdf_sel = None;
                    cx.notify();
                    return;
                }
            }
        }
        let Some(st) = self.cur().pdf.clone() else {
            return;
        };
        let page = self.cur().pdf_page.min(st.pages.saturating_sub(1));
        let len = self
            .cur()
            .pdf_text
            .get(page)
            .and_then(|c| c.as_ref())
            .map(|c| c.len())
            .unwrap_or(0);
        if len == 0 {
            self.show_toast("当前页没有可选择的文本层（可能是扫描版 PDF）".to_string(), cx);
            return;
        }
        self.pdf_sel = Some(PdfSelection {
            anchor: PdfPos { page, idx: 0 },
            focus: PdfPos { page, idx: len - 1 },
        });
        cx.notify();
    }

    fn context_menu_items(&self) -> Vec<CtxEntry> {
        let sep = || CtxEntry::Separator;
        let act = |label: &str, a: CtxAction| CtxEntry::Action(label.to_string(), a);
        let mut items: Vec<CtxEntry> = Vec::new();
        let tab = self.cur();
        let ocr_here = self
            .ocr_overlay
            .as_ref()
            .is_some_and(|o| o.tab_uid == tab.uid && o.path == tab.path);
        let ocr_has_lines = matches!(&self.ocr_ui, OcrUi::Done { lines, .. } if !lines.is_empty());
        let ocr_translated = matches!(&self.ocr_ui, OcrUi::Done { translation: Some(_), .. });

        // OCR 相关动作合并进二级菜单；翻译语种也放到单独的二级菜单
        let mut ocr_menu: Vec<CtxEntry> = Vec::new();
        if ocr_here {
            ocr_menu.push(act("重新识别", CtxAction::OcrCurrent));
        } else if tab.pdf.is_some() {
            ocr_menu.push(act("识别当前页", CtxAction::OcrCurrent));
        } else {
            ocr_menu.push(act("识别图片文字", CtxAction::OcrCurrent));
        }
        if ocr_here && ocr_has_lines {
            ocr_menu.push(sep());
            ocr_menu.push(act(
                if self.ocr_show_translation && ocr_translated {
                    "复制译文"
                } else {
                    "复制识别文字"
                },
                CtxAction::OcrCopyText,
            ));
            if ocr_translated {
                ocr_menu.push(act(
                    if self.ocr_show_translation {
                        "显示 OCR 原文"
                    } else {
                        "显示译文"
                    },
                    CtxAction::OcrToggleTranslation,
                ));
            }
            ocr_menu.push(act(
                if self.ocr_overlay_on {
                    "隐藏 OCR 覆盖"
                } else {
                    "显示 OCR 覆盖"
                },
                CtxAction::OcrToggleOverlay,
            ));
        }
        let mut translate_menu: Vec<CtxEntry> = Vec::new();
        if ocr_here && ocr_has_lines {
            for l in crate::translate::COMMON_LANGUAGES {
                translate_menu.push(act(&l.label(), CtxAction::OcrTranslate(l.code)));
            }
            if !crate::translate::MORE_LANGUAGES.is_empty() {
                translate_menu.push(sep());
                for l in crate::translate::MORE_LANGUAGES {
                    translate_menu.push(act(&l.label(), CtxAction::OcrTranslate(l.code)));
                }
            }
        }

        if let Some(edit) = tab.edit.as_ref() {
            if edit.crop_mode {
                items.push(act("应用裁切", CtxAction::EditApplyCrop));
                items.push(act("重置选区为整张图", CtxAction::EditCrop));
                items.push(act("取消裁切", CtxAction::EditCancelCrop));
            } else {
                items.push(act("裁切…", CtxAction::EditCrop));
                items.push(act("向左旋转 90°", CtxAction::EditRotateL));
                items.push(act("向右旋转 90°", CtxAction::EditRotateR));
                items.push(act("水平翻转", CtxAction::EditFlipH));
                items.push(act("垂直翻转", CtxAction::EditFlipV));
                items.push(act("重置修改", CtxAction::EditReset));
                items.push(sep());
                items.push(act("另存为…", CtxAction::EditSaveAs));
                if let Some(p) = tab.path.as_ref() {
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if viewer::can_overwrite_ext(&ext) {
                        let label = if self.overwrite_armed {
                            "再点一次确认覆盖"
                        } else {
                            "覆盖保存"
                        };
                        items.push(act(label, CtxAction::EditOverwrite));
                    }
                }
            }
            items.push(sep());
            items.push(act("退出编辑", CtxAction::ExitEdit));
            return items;
        }
        if tab.pdf.is_some() {
            items.push(act("上一页", CtxAction::PrevPage));
            items.push(act("下一页", CtxAction::NextPage));
            items.push(sep());
            items.push(act("复制选中文本（Ctrl+C）", CtxAction::CopyText));
            items.push(act("全选当前页文本（Ctrl+A）", CtxAction::SelectAllText));
            if !ocr_menu.is_empty() {
                items.push(CtxEntry::Submenu("OCR".into(), ocr_menu));
            }
            if !translate_menu.is_empty() {
                items.push(CtxEntry::Submenu("翻译".into(), translate_menu));
            }
            items.push(sep());
            items.push(act("适应窗口", CtxAction::Fit));
            items.push(act("实际大小 1:1", CtxAction::ActualSize));
            items.push(act("放大", CtxAction::ZoomIn));
            items.push(act("缩小", CtxAction::ZoomOut));
            let page = tab.pdf_page;
            let has_bm = tab.pdf_bookmarks.contains(&page);
            items.push(act(
                if has_bm {
                    "移除当前页书签"
                } else {
                    "添加当前页书签"
                },
                CtxAction::ToggleBookmark,
            ));
            items.push(sep());
            items.push(act("打印…", CtxAction::Print));
            items.push(act("设置中心", CtxAction::OpenSettings));
            return items;
        }
        if tab.loaded.is_some() {
            items.push(act("适应窗口", CtxAction::Fit));
            items.push(act("实际大小 1:1", CtxAction::ActualSize));
            items.push(act("放大", CtxAction::ZoomIn));
            items.push(act("缩小", CtxAction::ZoomOut));
            items.push(sep());
            items.push(act("向右旋转 90°", CtxAction::RotateCw));
            items.push(act("向左旋转 90°", CtxAction::RotateCcw));
            if !ocr_menu.is_empty() {
                items.push(CtxEntry::Submenu("OCR".into(), ocr_menu));
            }
            if !translate_menu.is_empty() {
                items.push(CtxEntry::Submenu("翻译".into(), translate_menu));
            }
            items.push(act("编辑图片", CtxAction::ToggleEdit));
            items.push(act(
                if self.info_open {
                    "隐藏图片信息"
                } else {
                    "显示图片信息"
                },
                CtxAction::ToggleInfo,
            ));
            items.push(sep());
            items.push(act("打印…", CtxAction::Print));
            items.push(act("设置中心", CtxAction::OpenSettings));
        } else {
            items.push(act("打开文件…", CtxAction::OpenFile));
            items.push(act("设置中心", CtxAction::OpenSettings));
            items.push(act("切换明暗主题", CtxAction::ToggleTheme));
        }
        items
    }
    fn run_ctx_action(&mut self, action: CtxAction, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.context_submenu = None;
        match action {
            CtxAction::OpenFile => self.open_dialog(cx),
            CtxAction::Fit => self.reset_fit(cx),
            CtxAction::ActualSize => self.actual_size(cx),
            CtxAction::ZoomIn => self.zoom_by(1.25, cx),
            CtxAction::ZoomOut => self.zoom_by(0.8, cx),
            CtxAction::RotateCw => self.rotate_by(90, cx),
            CtxAction::RotateCcw => self.rotate_by(-90, cx),
            CtxAction::ToggleInfo => {
                self.info_open = !self.info_open;
                self.persist();
            }
            CtxAction::ToggleTheme => {
                self.mode = self.mode.toggled();
                self.persist();
            }
            CtxAction::OpenSettings => self.settings_open = true,
            CtxAction::Print => self.print_current(window, cx),
            CtxAction::ToggleEdit => self.toggle_edit(cx),
            CtxAction::EditCrop => self.edit_begin_crop(cx),
            CtxAction::EditApplyCrop => self.edit_apply_crop(cx),
            CtxAction::EditCancelCrop => self.edit_cancel_crop(cx),
            CtxAction::EditRotateL => self.edit_rotate(-90, cx),
            CtxAction::EditRotateR => self.edit_rotate(90, cx),
            CtxAction::EditFlipH => self.edit_flip(true, cx),
            CtxAction::EditFlipV => self.edit_flip(false, cx),
            CtxAction::EditReset => self.edit_reset(cx),
            CtxAction::EditSaveAs => self.edit_save_as(cx),
            CtxAction::EditOverwrite => self.edit_overwrite(cx),
            CtxAction::ExitEdit => self.exit_edit(cx),
            CtxAction::PrevPage => self.nav(-1, cx),
            CtxAction::NextPage => self.nav(1, cx),
            CtxAction::CopyText => self.copy_pdf_selection(cx),
            CtxAction::SelectAllText => self.select_all_pdf_text(cx),
            CtxAction::ToggleBookmark => {
                let page = self.cur().pdf_page;
                self.toggle_pdf_bookmark(page, cx);
            }
            CtxAction::OcrCurrent => self.start_ocr_current(cx),
            CtxAction::OcrTranslate(code) => self.translate_ocr_to(code, cx),
            CtxAction::OcrToggleTranslation => self.toggle_ocr_text_mode(cx),
            CtxAction::OcrToggleOverlay => self.toggle_ocr_overlay(cx),
            CtxAction::OcrCopyText => self.copy_ocr_text(cx),
        }
        cx.notify();
    }

    fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.zoom_by_at(factor, None, cx);
    }

    fn zoom_by_at(&mut self, factor: f32, anchor: Option<(f32, f32)>, cx: &mut Context<Self>) {
        if self.cur().edit.is_some() {
            return;
        }
        let slot = self.active.min(self.tabs.len().saturating_sub(1));
        let (sw, sh) = self.stage_size;
        self.zoom_slot_by_at(slot, sw, sh, factor, anchor, cx);
        // 分栏锁定：聚焦侧缩放时另一侧按同一倍数同步缩放
        if self.split_on && self.split_lock && self.tabs.len() > 1 {
            let other = self.split_other.min(self.tabs.len() - 1);
            if other != slot {
                self.zoom_slot_by_at(other, sw, sh, factor, None, cx);
            }
        }
    }

    /// 对指定标签按 anchor 位置缩放，stage 宽高可传入分栏后单侧的尺寸
    fn zoom_slot_by_at(
        &mut self,
        slot: usize,
        sw: f32,
        sh: f32,
        factor: f32,
        anchor: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        if slot >= self.tabs.len() || self.tabs[slot].edit.is_some() {
            return;
        }
        let (sw, sh) = (sw.max(1.0), sh.max(1.0));
        let (ax, ay) = anchor
            .map(|(x, y)| (x.clamp(0.0, sw), y.clamp(0.0, sh)))
            .unwrap_or((sw / 2.0, sh / 2.0));
        let fit_base = {
            let tab = &self.tabs[slot];
            let (iw, ih) = tab.dims();
            let (vw, vh) = if tab.rot == 90 || tab.rot == 270 {
                (ih, iw)
            } else {
                (iw, ih)
            };
            fit_scale(sw, sh, vw, vh).max(0.01)
        };
        // PDF 的缩放：切换 / 保持在连续滚动模式，以鼠标位置为锚点保持页面内容位置
        if let Some(st) = self.tabs[slot].pdf.clone() {
            let old_fit = self.tabs[slot].fit;
            let old_zoom = self.tabs[slot].zoom;
            let base = if old_fit { fit_base } else { old_zoom };
            let new_zoom = ((base * factor * 100.0).round() / 100.0).clamp(0.05, 40.0);
            let cur_page = self.tabs[slot].pdf_page.min(st.pages.saturating_sub(1));
            let rot = self.tabs[slot].rot;
            let old_pan_x = f32::from(self.tabs[slot].pan.x);
            let (new_scroll, new_pan_x);
            if old_fit {
                // 从适应视图放大：先算鼠标落在当前页的哪个相对位置，再放进连续页面流
                let (dw, dh) = st.display_size_for_rot(cur_page, rot);
                let dw = dw as f32;
                let dh = dh as f32;
                let old_dw = (dw * base).max(1.0);
                let old_dh = (dh * base).max(1.0);
                let left = (sw - old_dw) / 2.0 + old_pan_x;
                let top = (sh - old_dh) / 2.0;
                let rx = ((ax - left) / old_dw).clamp(0.0, 1.0);
                let ry = ((ay - top) / old_dh).clamp(0.0, 1.0);
                let (boxes, _total_h) = pdf_cont_layout(&st.page_sizes, new_zoom, sw, sh, rot);
                let b = boxes.get(cur_page).copied().unwrap_or((0.0, 0.0, 0.0));
                new_scroll = b.0 + ry * b.2 - ay;
                let x_new = (sw - b.1) / 2.0;
                new_pan_x = ax - x_new - rx * b.1;
            } else {
                // 连续滚动：保持鼠标下面的页面内容不动
                let (old_boxes, _old_total) = pdf_cont_layout(&st.page_sizes, old_zoom, sw, sh, rot);
                let old_scroll = self.tabs[slot].pdf_scroll;
                let content_y = old_scroll + ay;
                let mut idx = cur_page.min(old_boxes.len().saturating_sub(1));
                let mut best_d = f32::MAX;
                for (i, b) in old_boxes.iter().enumerate() {
                    if content_y >= b.0 && content_y <= b.0 + b.2 {
                        idx = i;
                        best_d = 0.0;
                        break;
                    }
                    let d = if content_y < b.0 {
                        b.0 - content_y
                    } else {
                        content_y - (b.0 + b.2)
                    };
                    if d < best_d {
                        best_d = d;
                        idx = i;
                    }
                }
                let ob = old_boxes.get(idx).copied().unwrap_or((0.0, 1.0, 1.0));
                let old_left = (sw - ob.1) / 2.0 + old_pan_x;
                let rx = ((ax - old_left) / ob.1.max(1.0)).clamp(0.0, 1.0);
                let ry = ((content_y - ob.0) / ob.2.max(1.0)).clamp(0.0, 1.0);
                let (new_boxes, _new_total) = pdf_cont_layout(&st.page_sizes, new_zoom, sw, sh, rot);
                let nb = new_boxes.get(idx).copied().unwrap_or((0.0, 1.0, 1.0));
                new_scroll = nb.0 + ry * nb.2 - ay;
                let x_new = (sw - nb.1) / 2.0;
                new_pan_x = ax - x_new - rx * nb.1;
            }
            let tab = &mut self.tabs[slot];
            tab.fit = false;
            tab.zoom = new_zoom;
            tab.pdf_scroll = new_scroll;
            tab.pan = point(px(new_pan_x), px(0.));
            cx.notify();
            return;
        }
        let tab = &self.tabs[slot];
        let base = if tab.fit { fit_base } else { tab.zoom };
        let new_zoom = ((base * factor * 100.0).round() / 100.0).clamp(0.05, 40.0);
        let (iw, ih) = tab.dims();
        let (vw, vh) = if tab.rot == 90 || tab.rot == 270 {
            (ih, iw)
        } else {
            (iw, ih)
        };
        let (pan_x, pan_y) = (f32::from(tab.pan.x), f32::from(tab.pan.y));
        let old_dw = (vw * base).max(1.0);
        let old_dh = (vh * base).max(1.0);
        let (new_pan_x, new_pan_y) = if vw > 0.0 && vh > 0.0 {
            let left = (sw - old_dw) / 2.0 + pan_x;
            let top = (sh - old_dh) / 2.0 + pan_y;
            let rx = (ax - left) / old_dw;
            let ry = (ay - top) / old_dh;
            let new_dw = (vw * new_zoom).max(1.0);
            let new_dh = (vh * new_zoom).max(1.0);
            (
                ax - rx * new_dw - (sw - new_dw) / 2.0,
                ay - ry * new_dh - (sh - new_dh) / 2.0,
            )
        } else {
            (0.0, 0.0)
        };
        let tab = &mut self.tabs[slot];
        tab.fit = false;
        tab.zoom = new_zoom;
        tab.pan = point(px(new_pan_x), px(new_pan_y));
        cx.notify();
    }

    /// 画布局部坐标是否落在指定标签当前显示的图片范围内
    fn image_click_hits(&self, slot: usize, sw: f32, sh: f32, ax: f32, ay: f32) -> bool {
        let Some(tab) = self.tabs.get(slot) else {
            return false;
        };
        if tab.pdf.is_some() {
            return false;
        }
        let (iw, ih) = tab.dims();
        if iw <= 0.0 || ih <= 0.0 || sw <= 0.0 || sh <= 0.0 {
            return false;
        }
        let (vw, vh) = if tab.rot == 90 || tab.rot == 270 {
            (ih, iw)
        } else {
            (iw, ih)
        };
        let base = if tab.fit {
            fit_scale(sw, sh, vw, vh)
        } else {
            tab.zoom
        };
        let dw = (vw * base).max(1.0);
        let dh = (vh * base).max(1.0);
        let left = (sw - dw) / 2.0 + f32::from(tab.pan.x);
        let top = (sh - dh) / 2.0 + f32::from(tab.pan.y);
        ax >= left && ax <= left + dw && ay >= top && ay <= top + dh
    }

    /// 图片双击：适应窗口 ↔ 1:1 切换；切到 1:1 时让双击位置下的图像内容留在鼠标处
    fn toggle_slot_fit_actual_at(
        &mut self,
        slot: usize,
        sw: f32,
        sh: f32,
        anchor: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        if slot >= self.tabs.len()
            || self.tabs[slot].pdf.is_some()
            || self.tabs[slot].edit.is_some()
        {
            return;
        }
        if self.tabs[slot].fit {
            let (sw, sh) = (sw.max(1.0), sh.max(1.0));
            let (ax, ay) = anchor
                .map(|(x, y)| (x.clamp(0.0, sw), y.clamp(0.0, sh)))
                .unwrap_or((sw / 2.0, sh / 2.0));
            let tab = &self.tabs[slot];
            let (iw, ih) = tab.dims();
            if iw <= 0.0 || ih <= 0.0 {
                return;
            }
            let (vw, vh) = if tab.rot == 90 || tab.rot == 270 {
                (ih, iw)
            } else {
                (iw, ih)
            };
            let fs = fit_scale(sw, sh, vw, vh).max(0.01);
            let old_dw = (vw * fs).max(1.0);
            let old_dh = (vh * fs).max(1.0);
            let left = (sw - old_dw) / 2.0 + f32::from(tab.pan.x);
            let top = (sh - old_dh) / 2.0 + f32::from(tab.pan.y);
            let rx = ((ax - left) / old_dw).clamp(0.0, 1.0);
            let ry = ((ay - top) / old_dh).clamp(0.0, 1.0);
            let new_dw = vw.max(1.0);
            let new_dh = vh.max(1.0);
            let new_pan_x = ax - rx * new_dw - (sw - new_dw) / 2.0;
            let new_pan_y = ay - ry * new_dh - (sh - new_dh) / 2.0;
            let tab = &mut self.tabs[slot];
            tab.fit = false;
            tab.zoom = 1.0;
            tab.pan = point(px(new_pan_x), px(new_pan_y));
            cx.notify();
        } else {
            // 非适应状态（1:1 或任意放大）双击回到适应窗口
            let tab = &mut self.tabs[slot];
            tab.fit = true;
            tab.zoom = 1.0;
            tab.pan = point(px(0.), px(0.));
            cx.notify();
        }
    }

    fn reset_fit(&mut self, cx: &mut Context<Self>) {
        if self.cur().edit.is_some() {
            return;
        }
        let slot = self.active.min(self.tabs.len() - 1);
        if self.tabs[slot].pdf.is_some() {
            let page = self.tabs[slot].pdf_page;
            {
                let tab = &mut self.tabs[slot];
                Self::cancel_pdf_page_batch(tab);
            }
            let _ = self.load_pdf_page_into_loaded(slot, page);
            let tab = &mut self.tabs[slot];
            self.pdf_sel = None;
            self.pdf_selecting = false;
            self.clear_pdf_crops(slot);
        }
        let tab = &mut self.tabs[slot];
        tab.fit = true;
        tab.zoom = 1.0;
        tab.pdf_scroll = 0.0;
        tab.pan = point(px(0.), px(0.));
        cx.notify();
    }

    fn actual_size(&mut self, cx: &mut Context<Self>) {
        if self.cur().edit.is_some() {
            return;
        }
        let slot = self.active.min(self.tabs.len() - 1);
        if let Some(st) = self.tabs[slot].pdf.clone() {
            let (sw, sh) = self.stage_size;
            let sh = sh.max(1.0);
            let cur_page = self.tabs[slot].pdf_page;
            let rot = self.tabs[slot].rot;
            let (boxes, total_h) = pdf_cont_layout(&st.page_sizes, 1.0, sw.max(1.0), sh, rot);
            let (lo, hi) = pdf_scroll_bounds(total_h, sh);
            let b = boxes.get(cur_page).copied().unwrap_or((0.0, 0.0, 0.0));
            // 让当前页在窗口中居中；内容比窗口矮时上下留白居中，不再贴到窗口顶部
            let scroll = (b.0 + b.2 / 2.0 - sh / 2.0).clamp(lo, hi);
            let tab = &mut self.tabs[slot];
            tab.fit = false;
            tab.zoom = 1.0;
            tab.pdf_scroll = scroll;
            tab.pan = point(px(0.), px(0.));
            self.pdf_sel = None;
            cx.notify();
            return;
        }
        let tab = &mut self.tabs[slot];
        tab.fit = false;
        tab.zoom = 1.0;
        tab.pan = point(px(0.), px(0.));
        cx.notify();
    }

    fn open_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if !paths.is_empty() {
                    let _ = this.update(cx, |this, cx| this.open_paths(paths, cx));
                }
            }
        })
        .detach();
    }

    fn title(&self) -> String {
        match self.cur().path.as_ref().and_then(|p| p.file_name()) {
            Some(name) => format!("{} — Velo", name.to_string_lossy()),
            None => "Velo".to_string(),
        }
    }

    /// 分栏视图里的单侧画面（图片 / PDF 均可显示；聚焦侧拥有完整工具栏与交互）
    fn render_split_pane(
        &mut self,
        side: SplitSide,
        slot: usize,
        pane_w: f32,
        pane_h: f32,
        focused: bool,
        sidebar_w: f32,
        pane_x: f32,
        pal: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let pane_uid = self.tabs.get(slot).map(|t| t.uid).unwrap_or(0);
        let pane_path = self.tabs.get(slot).and_then(|t| t.path.clone());
        let pane_rot = self.tabs.get(slot).map(|t| t.rot).unwrap_or(0);
        let pane_ocr = if self.ocr_overlay_on && !self.settings_open {
            self.ocr_overlay.clone().filter(|o| {
                o.tab_uid == pane_uid && o.path == pane_path && o.rot == pane_rot
            })
        } else {
            None
        };
        let pane_ocr_sel = pane_ocr
            .as_ref()
            .map(|ov| self.ocr_sel_rects_for_page(ov))
            .unwrap_or_default();
        // 大图分块渲染：先为这一侧画布发起当前可见区域的解码请求，再取快照绘制
        {
            let pre = self.tabs.get(slot).and_then(|t| {
                if t.pdf.is_some() || t.edit.is_some() {
                    return None;
                }
                let src = t.loaded.as_ref()?.tiled.clone()?;
                let lw = t.loaded.as_ref()?.width as f32;
                let lh = t.loaded.as_ref()?.height as f32;
                let (vw, vh) = if t.rot == 90 || t.rot == 270 {
                    (lh, lw)
                } else {
                    (lw, lh)
                };
                let sc = if t.fit {
                    fit_scale(pane_w, pane_h, vw, vh)
                } else {
                    t.zoom
                };
                let dw = (vw * sc).max(1.0);
                let dh = (vh * sc).max(1.0);
                let left = (pane_w - dw) / 2.0 + f32::from(t.pan.x);
                let top = (pane_h - dh) / 2.0 + f32::from(t.pan.y);
                let rot = t.rot;
                let chan = t.chan;
                let req = tiled_visible_request(
                    vw, vh, dw, dh, left, top, pane_w, pane_h, rot, chan, self.dpr,
                );
                Some((src, rot, chan, req))
            });
            if let Some((src, rot, chan, req)) = pre {
                self.ensure_tiled_overview(slot, &src, rot, chan);
                if let Some(req) = req {
                    self.ensure_tiled_region(slot, src, req, cx);
                }
            }
        }
        let tab = match self.tabs.get(slot) {
            Some(t) => t,
            None => &self.tabs[0],
        };
        let mut body = div().relative().size_full().overflow_hidden();
        if let Some(pdf) = &tab.pdf {
            if tab.fit {
                let pages = pdf.pages.max(1);
                let page = tab.pdf_page.min(pages - 1);
                let (dw0, dh0) = pdf.display_size_for_rot(page, tab.rot);
                let (dw0, dh0) = (dw0 as f32, dh0 as f32);
                let sc = fit_scale(pane_w, pane_h, dw0, dh0).max(0.01);
                let w = (dw0 * sc).max(1.0);
                let h = (dh0 * sc).max(1.0);
                // 1px 边框同样会让内容区比盒子小 2px：覆盖层与选框都按内容区尺寸算
                let cw = (w - 2.0).max(1.0);
                let ch = (h - 2.0).max(1.0);
                let left = (pane_w - w) / 2.0;
                let top = (pane_h - h) / 2.0;
                let img_opt = tab
                    .pdf_pages
                    .get(page)
                    .and_then(|o| o.as_ref())
                    .map(|p| p.image.clone());
                let mut pg = div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(w))
                    .h(px(h))
                    .bg(rgb(0xffffff))
                    .border_1()
                    .border_color(gpui::rgba(0x00000024))
                    .overflow_hidden();
                if let Some(im) = img_opt {
                    pg = pg.child(
                        img(gpui::ImageSource::Render(im))
                            .size_full()
                            .object_fit(ObjectFit::Fill),
                    );
                } else {
                    pg = pg.child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.))
                            .text_color(rgb(0x9aa0a6))
                            .child(format!("正在渲染第 {} 页…", page + 1)),
                    );
                }
                if focused && self.pdf_sel.is_some() {
                    for r in self.pdf_sel_rects_for_page(page) {
                        pg = pg.child(
                            div()
                                .absolute()
                                .left(px(r[0] * cw))
                                .top(px(r[1] * ch))
                                .w(px(((r[2] - r[0]) * cw).max(1.0)))
                                .h(px(((r[3] - r[1]) * ch).max(1.0)))
                                .bg(gpui::rgba(0x3b82f666)),
                        );
                    }
                }
                if let Some(ov) = pane_ocr.as_ref() {
                    if ov.page == Some(page) {
                        for d in ocr_overlay_children(ov, cw, ch) {
                            pg = pg.child(d);
                        }
                        for d in ocr_highlight_children(&pane_ocr_sel, cw, ch) {
                            pg = pg.child(d);
                        }
                    }
                }
                body = body.child(pg);
            } else {
                let (boxes, total_h) = pdf_cont_layout(&pdf.page_sizes, tab.zoom, pane_w, pane_h, tab.rot);
                let (lo, hi) = pdf_scroll_bounds(total_h, pane_h);
                let scroll = tab.pdf_scroll.clamp(lo, hi);
                for (i, b) in boxes.iter().enumerate() {
                    let top = b.0 - scroll;
                    let (w, h) = (b.1, b.2);
                    // 边框占掉 2px，覆盖层/选框按内容区尺寸定位
                    let cw = (w - 2.0).max(1.0);
                    let ch = (h - 2.0).max(1.0);
                    if top + h < -4.0 || top > pane_h + 4.0 {
                        continue;
                    }
                    let x = (pane_w - w) / 2.0 + f32::from(tab.pan.x);
                    let mut pg = div()
                        .relative()
                        .absolute()
                        .left(px(x))
                        .top(px(top))
                        .w(px(w))
                        .h(px(h))
                        .bg(rgb(0xffffff))
                        .border_1()
                        .border_color(gpui::rgba(0x00000024))
                        .overflow_hidden();
                    let img_opt = tab
                        .pdf_pages
                        .get(i)
                        .and_then(|o| o.as_ref())
                        .map(|p| p.image.clone());
                    if let Some(im) = img_opt {
                        pg = pg.child(
                            img(gpui::ImageSource::Render(im))
                                .size_full()
                                .object_fit(ObjectFit::Fill),
                        );
                    } else {
                        pg = pg.child(
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.))
                                .text_color(rgb(0x9aa0a6))
                                .child(format!("正在渲染第 {} 页…", i + 1)),
                        );
                    }
                    if focused && self.pdf_sel.is_some() {
                        for r in self.pdf_sel_rects_for_page(i) {
                            pg = pg.child(
                                div()
                                    .absolute()
                                    .left(px(r[0] * cw))
                                    .top(px(r[1] * ch))
                                    .w(px(((r[2] - r[0]) * cw).max(1.0)))
                                    .h(px(((r[3] - r[1]) * ch).max(1.0)))
                                    .bg(gpui::rgba(0x3b82f666)),
                            );
                        }
                    }
                    if let Some(ov) = pane_ocr.as_ref() {
                        if ov.page == Some(i) {
                            for d in ocr_overlay_children(ov, cw, ch) {
                                pg = pg.child(d);
                            }
                            for d in ocr_highlight_children(&pane_ocr_sel, cw, ch) {
                                pg = pg.child(d);
                            }
                        }
                    }
                    body = body.child(pg);
                }
            }
        } else if let Some(l) = &tab.loaded {
            let (lw, lh) = (l.width as f32, l.height as f32);
            let (vw, vh) = if tab.rot == 90 || tab.rot == 270 {
                (lh, lw)
            } else {
                (lw, lh)
            };
            let im = tab
                .view
                .as_ref()
                .filter(|(r, c, _)| *r == tab.rot && *c == tab.chan)
                .map(|(_, _, im)| im.clone())
                .unwrap_or_else(|| l.image.clone());
            let sc = if tab.fit {
                fit_scale(pane_w, pane_h, vw, vh)
            } else {
                tab.zoom
            };
            let dw = (vw * sc).max(1.0);
            let dh = (vh * sc).max(1.0);
            let left = (pane_w - dw) / 2.0 + f32::from(tab.pan.x);
            let top = (pane_h - dh) / 2.0 + f32::from(tab.pan.y);
            let mut img_box = div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(dw))
                .h(px(dh))
                .bg(rgb(0xffffff))
                .overflow_hidden();
            // 透明像素用棋盘格衬底显示（白底 + 灰色棋盘格），
            // 这样透明区域和真正的不透明白色内容能一眼区分。
            img_box = img_box.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(dw))
                    .h(px(dh))
                    .bg(gpui::checkerboard(rgb(0xd8d8d8), 10.0)),
            );
            let tiled_base = if l.tiled.is_some() {
                tab.tiled
                    .as_ref()
                    .and_then(|ts| ts.overview.as_ref())
                    .filter(|(r, c, _)| *r == tab.rot && *c == tab.chan)
                    .map(|(_, _, im)| im.clone())
            } else {
                None
            };
            if let Some(base) = tiled_base {
                img_box = img_box.child(
                    img(gpui::ImageSource::Render(base))
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                );
                if let Some(b) = tab
                    .tiled
                    .as_ref()
                    .and_then(|ts| ts.bitmap.as_ref())
                    .filter(|b| {
                        b.rot == tab.rot
                            && b.chan == tab.chan
                            && l.tiled.as_ref().is_some_and(|s| {
                                b.lod_milli >= s.overview_lod_milli().saturating_mul(80) / 100
                            })
                    })
                {
                    let bl = b.ox / vw * dw;
                    let bt = b.oy / vh * dh;
                    let bw = (b.ow / vw * dw).max(1.0);
                    let bh = (b.oh / vh * dh).max(1.0);
                    img_box = img_box.child(
                        div()
                            .absolute()
                            .left(px(bl))
                            .top(px(bt))
                            .w(px(bw))
                            .h(px(bh))
                            .overflow_hidden()
                            .child(
                                img(gpui::ImageSource::Render(b.image.clone()))
                                    .size_full()
                                    .object_fit(ObjectFit::Fill),
                            ),
                    );
                }
            } else {
                img_box = img_box.child(img(im).size_full().object_fit(ObjectFit::Fill));
            }
            if let Some(ov) = pane_ocr.as_ref() {
                if ov.page.is_none() {
                    for d in ocr_overlay_children(ov, dw, dh) {
                        img_box = img_box.child(d);
                    }
                    for d in ocr_highlight_children(&pane_ocr_sel, dw, dh) {
                        img_box = img_box.child(d);
                    }
                }
            }
            body = body.child(img_box);
        } else if let Some(err) = &tab.error {
            body = body.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(12.))
                    .text_size(px(10.5))
                    .text_color(pal.ink_muted)
                    .child(err.clone()),
            );
        } else {
            body = body.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.))
                    .text_color(pal.ink_faint)
                    .child(if tab.loading { "正在加载…" } else { "未打开文件" }),
            );
        }
        let name = tab.name();
        let editing_tab = tab.edit.is_some();
        let crop_tab = tab.edit.as_ref().is_some_and(|e| e.crop_mode);
        let pdf_tab = tab.pdf.is_some();
        let dragging_here = self.dragging && self.drag_side == Some(side);
        let text_hover = pdf_tab && !editing_tab && (self.pdf_selecting || self.pdf_hover_text);
        let hide_pane_badge = self.ocr_overlay_on && self.ocr_overlay.is_some();
        let mut pane = div()
            .id(if matches!(side, SplitSide::Left) {
                "split-pane-left"
            } else {
                "split-pane-right"
            })
            .relative()
            .flex_none()
            .w(px(pane_w))
            .h(px(pane_h))
            .bg(pal.stage)
            .border_t_1()
            .border_b_1()
            .when(matches!(side, SplitSide::Left), |d| d.border_l_1())
            .when(matches!(side, SplitSide::Right), |d| d.border_r_1())
            .border_color(if focused {
                pal.accent
            } else {
                pal.border.opacity(0.6)
            })
            .overflow_hidden()
            .when(self.split_resizing, |d| d.cursor_col_resize())
            .when(!self.split_resizing && crop_tab, |d| d.cursor_crosshair())
            .when(
                !self.split_resizing && !editing_tab && dragging_here,
                |d| d.cursor_grabbing(),
            )
            .when(
                !self.split_resizing
                    && !editing_tab
                    && !dragging_here
                    && text_hover,
                |d| d.cursor_text(),
            )
            .when(
                !self.split_resizing
                    && !editing_tab
                    && !dragging_here
                    && !text_hover
                    && !tab.fit
                    && tab.loaded.is_some()
                    && tab.error.is_none(),
                |d| d.cursor_grab(),
            )
            .child(body)
            .when(!hide_pane_badge, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(8.))
                        .top(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .max_w(px((pane_w - 16.0).max(40.0)))
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .bg(pal.pane.opacity(0.92))
                        .border_1()
                        .border_color(if focused { pal.accent } else { pal.hairline })
                        .child(
                            div()
                                .flex_none()
                                .size(px(5.))
                                .rounded(px(2.5))
                                .bg(if focused { pal.accent } else { pal.ink_faint }),
                        )
                        .child(
                            div()
                                .min_w(px(0.))
                                .text_size(px(10.))
                                .text_color(if focused { pal.ink } else { pal.ink_muted })
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(format!(
                                    "{} · {}",
                                    if focused { "聚焦" } else { "对比" },
                                    name
                                )),
                        ),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _w, cx| {
                    let base_x = f32::from(event.position.x) - sidebar_w;
                    let base_y = f32::from(event.position.y) - crate::TITLEBAR_H;
                    let lx = base_x
                        - if matches!(side, SplitSide::Right) {
                            pane_x
                        } else {
                            0.0
                        };
                    let ly = base_y;
                    this.blur_inputs(cx);
                    this.focus_split_side(side, cx);
                    let cur_slot = this.split_slot(side);
                    if this
                        .tabs
                        .get(cur_slot)
                        .is_none_or(|t| t.edit.is_some() || t.loaded.is_none())
                    {
                        return;
                    }
                    let is_pdf = this.tabs[cur_slot].pdf.is_some();
                    let now = Instant::now();
                    let pos = event.position;
                    let uid = this.tabs[cur_slot].uid;
                    let is_dbl = !is_pdf
                        && this.tab_last_click.is_some_and(|(t, p, u)| {
                            u == uid
                                && now.duration_since(t).as_millis() < 450
                                && f32::from(pos.x - p.x).abs() < 8.0
                                && f32::from(pos.y - p.y).abs() < 8.0
                        });
                    this.tab_last_click = Some((now, pos, uid));
                    if is_dbl {
                        this.tab_last_click = None;
                        if this.image_click_hits(cur_slot, pane_w, pane_h, lx, ly) {
                            this.toggle_slot_fit_actual_at(
                                cur_slot,
                                pane_w,
                                pane_h,
                                Some((lx, ly)),
                                cx,
                            );
                        }
                        return;
                    }
                    let mut ocr_page_active = false;
                    if this.ocr_overlay_on {
                        if this.ocr_selection_start(
                            cur_slot, pane_w, pane_h, lx, ly, cx,
                        ) {
                            this.dragging = false;
                            this.drag_side = None;
                            return;
                        }
                        ocr_page_active = this
                            .ocr_overlay_hit_at(cur_slot, pane_w, pane_h, lx, ly)
                            .is_some();
                    }
                    if is_pdf && !ocr_page_active {
                        let started = this.pdf_selection_start(
                            cur_slot, pane_w, pane_h, lx, ly, cx,
                        );
                        if started {
                            this.dragging = false;
                            this.drag_side = None;
                            return;
                        }
                    }
                    if !this.tabs[cur_slot].fit {
                        this.dragging = true;
                        this.drag_side = Some(side);
                        this.pdf_hover_text = false;
                        this.drag_start = event.position;
                        this.pan_start = this.tabs[cur_slot].pan;
                        this.drag_scroll_start = this.tabs[cur_slot].pdf_scroll;
                        let other_slot = this.split_slot(side.other());
                        if let Some(ot) = this.tabs.get(other_slot) {
                            this.pan_start_other = ot.pan;
                            this.drag_scroll_start_other = ot.pdf_scroll;
                        }
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    this.blur_inputs(cx);
                    // 先让右键所在侧获得焦点，右键菜单才会针对这一栏的 OCR 副本
                    this.focus_split_side(side, cx);
                    this.context_submenu = None;
                    this.context_menu =
                        Some((f32::from(event.position.x), f32::from(event.position.y)));
                    cx.notify();
                }),
            );
        pane
    }

    /// 分栏模式的整个画布：左右两栏 + 单根分割线（中间锁链按钮、可拖动调宽）+ 交互
    fn render_split_stage(
        &mut self,
        left_w: f32,
        right_w: f32,
        pane_h: f32,
        pal: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let sidebar_w = self.stage_side_offset();
        let left_idx = self.split_slot(SplitSide::Left);
        let right_idx = self.split_slot(SplitSide::Right);
        let left_focused = self.split_focus == SplitSide::Left;
        let right_focused = self.split_focus == SplitSide::Right;
        let lock = self.split_lock;
        let dark = self.mode == Mode::Dark;
        let left = self.render_split_pane(
            SplitSide::Left,
            left_idx,
            left_w,
            pane_h,
            left_focused,
            sidebar_w,
            0.0,
            pal,
            cx,
        );
        let right = self.render_split_pane(
            SplitSide::Right,
            right_idx,
            right_w,
            pane_h,
            right_focused,
            sidebar_w,
            left_w,
            pal,
            cx,
        );
        let divider_w = 14.0_f32;
        let chain_fg = if lock { pal.accent } else { pal.ink_muted };
        let chain_bg = if lock { pal.accent_soft } else { pal.pane };
        let chain_border = if lock { pal.accent } else { pal.border };
        let divider = div()
            .id("split-divider")
            .absolute()
            .left(px(left_w - divider_w / 2.0))
            .top(px(0.))
            .w(px(divider_w))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    this.blur_inputs(cx);
                    this.dragging = false;
                    this.drag_side = None;
                    this.split_resizing = true;
                    this.split_resize_start_x = f32::from(event.position.x) - sidebar_w;
                    this.split_resize_start_ratio = this.split_ratio;
                    cx.notify();
                }),
            )
            .child(div().absolute().w(px(1.)).h_full().bg(pal.ink_faint.opacity(0.45)))
            .child(
                div()
                    .id("split-lock")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.))
                    .rounded(px(12.))
                    .bg(chain_bg)
                    .border_1()
                    .border_color(chain_border)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.hover))
                    .tip("点击切换两侧视图的同步锁定（锁定后拖动、翻页与缩放同步）", dark)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &gpui::MouseDownEvent, _w, cx| {
                            cx.stop_propagation();
                        }),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                        cx.stop_propagation();
                        this.toggle_split_lock(cx);
                    }))
                    .child(c::icon_svg(
                        if lock { c::ICO_LINK } else { c::ICO_UNLINK },
                        13.0,
                        chain_fg,
                    )),
            );
        div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_start()
            .size_full()
            .overflow_hidden()
            .when(self.split_resizing, |d| d.cursor_col_resize())
            .child(left)
            .child(right)
            .child(divider)
            .on_mouse_move(cx.listener(
                move |this, event: &gpui::MouseMoveEvent, _w, cx| {
                    if this.split_resizing {
                        let cur_x = f32::from(event.position.x) - sidebar_w;
                        let total = (left_w + right_w).max(1.0);
                        let ratio = (this.split_resize_start_ratio
                            + (cur_x - this.split_resize_start_x) / total)
                            .clamp(0.18, 0.82);
                        if (ratio - this.split_ratio).abs() > 0.0002 {
                            this.split_ratio = ratio;
                            cx.notify();
                        }
                        return;
                    }
                    let base_x = f32::from(event.position.x) - sidebar_w;
                    let ly = f32::from(event.position.y) - crate::TITLEBAR_H;
                    if this.ocr_selecting {
                        let sel_side = this.split_focus;
                        let sel_slot = this.split_slot(sel_side);
                        let sel_w = if matches!(sel_side, SplitSide::Left) {
                            left_w
                        } else {
                            right_w
                        };
                        let lx = if matches!(sel_side, SplitSide::Left) {
                            base_x
                        } else {
                            base_x - left_w
                        };
                        this.ocr_selection_extend(sel_slot, sel_w, pane_h, lx, ly, cx);
                        return;
                    }
                    if this.pdf_selecting {
                        let sel_side = this.split_focus;
                        let sel_slot = this.split_slot(sel_side);
                        let sel_w = if matches!(sel_side, SplitSide::Left) {
                            left_w
                        } else {
                            right_w
                        };
                        let lx = if matches!(sel_side, SplitSide::Left) {
                            base_x
                        } else {
                            base_x - left_w
                        };
                        this.pdf_selection_extend(
                            sel_slot, sel_w, pane_h, lx, ly, cx,
                        );
                        return;
                    }
                    if !this.dragging {
                        let side = if base_x >= left_w {
                            SplitSide::Right
                        } else {
                            SplitSide::Left
                        };
                        let slot = this.split_slot(side);
                        let side_w = if matches!(side, SplitSide::Left) {
                            left_w
                        } else {
                            right_w
                        };
                        let lx = if matches!(side, SplitSide::Left) {
                            base_x
                        } else {
                            base_x - left_w
                        };
                        let over_ocr = this
                            .ocr_overlay_hit_at(slot, side_w, pane_h, lx, ly)
                            .and_then(|(ov, nx, ny)| {
                                ocr_char_at_norm(&ov, nx, ny, false)
                            })
                            .is_some();
                        let over_text = if (base_x - left_w).abs() <= 7.0 {
                            false
                        } else if over_ocr {
                            true
                        } else if let Some(t) = this.tabs.get(slot) {
                            t.pdf.is_some()
                                && t.edit.is_none()
                                && t.loaded.is_some()
                                && this
                                    .pdf_point_to_page_at(slot, side_w, pane_h, lx, ly)
                                    .and_then(|(page, nx, ny)| {
                                        this.pdf_char_at(slot, page, nx, ny, false)
                                    })
                                    .is_some()
                        } else {
                            false
                        };
                        if over_text != this.pdf_hover_text {
                            this.pdf_hover_text = over_text;
                            cx.notify();
                        }
                        return;
                    }
                    let Some(side) = this.drag_side else {
                        return;
                    };
                    let slot = this.split_slot(side);
                    let Some(tab) = this.tabs.get(slot) else {
                        return;
                    };
                    if tab.fit {
                        return;
                    }
                    let side_w = if matches!(side, SplitSide::Left) {
                        left_w
                    } else {
                        right_w
                    };
                    let other_w = if matches!(side, SplitSide::Left) {
                        right_w
                    } else {
                        left_w
                    };
                    let dx = event.position.x - this.drag_start.x;
                    let dy = event.position.y - this.drag_start.y;
                    let base = this.pan_start;
                    let scroll0 = this.drag_scroll_start;
                    let is_pdf = tab.pdf.is_some();
                    if is_pdf {
                        let st = tab.pdf.clone().unwrap();
                        let (boxes, _total_h) =
                            pdf_cont_layout(&st.page_sizes, tab.zoom, side_w, pane_h, tab.rot);
                        // 与图片模式一致：PDF 也允许自由拖出窗口，不再夹在文档/窗口范围内
                        let new_scroll = scroll0 - f32::from(dy);
                        let mut best_page = this.tabs[slot].pdf_page;
                        let mut best_vis = -1.0_f32;
                        for (i, b) in boxes.iter().enumerate() {
                            let vis = ((b.0 + b.2).min(new_scroll + pane_h)
                                - b.0.max(new_scroll))
                            .max(0.0);
                            if vis > best_vis {
                                best_vis = vis;
                                best_page = i;
                            }
                        }
                        let new_pan = point(base.x + dx, px(0.));
                        let tab_m = &mut this.tabs[slot];
                        tab_m.pan = new_pan;
                        tab_m.pdf_scroll = new_scroll;
                        if best_vis > 0.0 {
                            tab_m.pdf_page = best_page;
                        }
                    } else {
                        this.tabs[slot].pan = point(base.x + dx, base.y + dy);
                    }
                    let p_pan = this.tabs[slot].pan;
                    let p_scroll = this.tabs[slot].pdf_scroll;
                    let p_page = this.tabs[slot].pdf_page;
                    let p_zoom = this.tabs[slot].zoom;
                    let p_is_pdf = this.tabs[slot].pdf.is_some();
                    let p_doc = this.tabs[slot].pdf.as_ref().map(|p| p.id);
                    if this.split_lock {
                        let other_slot = this.split_slot(side.other());
                        if other_slot != slot {
                            let base_o = this.pan_start_other;
                            let scroll_o = this.drag_scroll_start_other;
                            if let Some(ot) = this.tabs.get_mut(other_slot) {
                                if !ot.fit {
                                    if let Some(ost) = ot.pdf.clone() {
                                        let same_view = p_is_pdf
                                            && Some(ost.id) == p_doc
                                            && (ot.zoom - p_zoom).abs() < 0.002;
                                        if same_view {
                                            // 同一文档、同一比例时直接对齐两侧的平移/滚动值，
                                            // 不沿用可能因缩放锚点不同而残留在两侧的偏移差
                                            ot.pan = p_pan;
                                            ot.pdf_scroll = p_scroll;
                                            ot.pdf_page = p_page;
                                        } else {
                                            let (ob, _ototal) = pdf_cont_layout(
                                                &ost.page_sizes,
                                                ot.zoom,
                                                other_w,
                                                pane_h,
                                                ot.rot,
                                            );
                                            let oscroll = scroll_o - f32::from(dy);
                                            let mut best = ot.pdf_page;
                                            let mut best_vis = -1.0_f32;
                                            for (i, b) in ob.iter().enumerate() {
                                                let vis = ((b.0 + b.2).min(oscroll + pane_h)
                                                    - b.0.max(oscroll))
                                                .max(0.0);
                                                if vis > best_vis {
                                                    best_vis = vis;
                                                    best = i;
                                                }
                                            }
                                            ot.pan = point(base_o.x + dx, px(0.));
                                            ot.pdf_scroll = oscroll;
                                            if best_vis > 0.0 {
                                                ot.pdf_page = best;
                                            }
                                        }
                                    } else {
                                        if !p_is_pdf && (ot.zoom - p_zoom).abs() < 0.002 {
                                            ot.pan = p_pan;
                                        } else {
                                            ot.pan = point(base_o.x + dx, base_o.y + dy);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    cx.notify();
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _w, cx| {
                    let mut changed = false;
                    if this.split_resizing {
                        this.split_resizing = false;
                        changed = true;
                    }
                    if this.dragging {
                        this.dragging = false;
                        this.drag_side = None;
                        changed = true;
                    }
                    if this.pdf_selecting {
                        this.pdf_selecting = false;
                        changed = true;
                    }
                    if this.ocr_selecting {
                        this.ocr_selecting = false;
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _: &gpui::MouseUpEvent, _w, cx| {
                    if this.dragging {
                        this.dragging = false;
                        this.drag_side = None;
                        cx.notify();
                    }
                }),
            )
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _w, cx| {
                let dy: f32 = match event.delta {
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 60.0,
                    ScrollDelta::Lines(p) => p.y,
                };
                if dy.abs() <= 0.01 {
                    return;
                }
                let base_x = f32::from(event.position.x) - sidebar_w;
                let base_y = f32::from(event.position.y) - crate::TITLEBAR_H;
                let side = if base_x >= left_w {
                    SplitSide::Right
                } else {
                    SplitSide::Left
                };
                let lx = if matches!(side, SplitSide::Right) {
                    base_x - left_w
                } else {
                    base_x
                };
                let side_w = if matches!(side, SplitSide::Left) {
                    left_w
                } else {
                    right_w
                };
                let other_w = if matches!(side, SplitSide::Left) {
                    right_w
                } else {
                    left_w
                };
                let ly = base_y;
                let slot = this.split_slot(side);
                if this
                    .tabs
                    .get(slot)
                    .is_none_or(|t| t.edit.is_some() || t.loaded.is_none())
                {
                    return;
                }
                let mod_held = match this.zoom_mod {
                    ZoomMod::Ctrl => event.modifiers.control,
                    ZoomMod::Alt => event.modifiers.alt,
                    ZoomMod::Shift => event.modifiers.shift,
                };
                let is_pdf = this.tabs[slot].pdf.is_some();
                if is_pdf {
                    if this.wheel_zoom || mod_held {
                        this.wheel_acc = 0.0;
                        let factor = (1.0 + dy * 0.12).clamp(0.5, 2.0);
                        this.zoom_slot_by_at(
                            slot,
                            side_w,
                            pane_h,
                            factor,
                            Some((lx, ly)),
                            cx,
                        );
                        if this.split_lock {
                            let other = this.split_slot(side.other());
                            if other != slot
                                && this.tabs.get(other).is_some_and(|t| t.pdf.is_some())
                            {
                                let axo =
                                    (other_w / 2.0 + (lx - side_w / 2.0)).clamp(0.0, other_w);
                                let ayo = ly.clamp(0.0, pane_h);
                                this.zoom_slot_by_at(
                                    other,
                                    other_w,
                                    pane_h,
                                    factor,
                                    Some((axo, ayo)),
                                    cx,
                                );
                            }
                        }
                    } else if this.tabs[slot].fit {
                        this.wheel_acc += dy;
                        if this.wheel_acc.abs() >= 1.0 {
                            let delta = if this.wheel_acc > 0.0 { -1 } else { 1 };
                            this.wheel_acc = 0.0;
                            let total = this.tabs[slot]
                                .pdf
                                .as_ref()
                                .map(|p| p.pages)
                                .unwrap_or(0);
                            if total > 0 {
                                let cur = this.tabs[slot].pdf_page;
                                let next = (cur as isize + delta as isize)
                                    .clamp(0, total as isize - 1)
                                    as usize;
                                this.tabs[slot].pdf_page = next;
                                this.tabs[slot].pdf_scroll = 0.0;
                                this.tabs[slot].pan = point(px(0.), px(0.));
                                if this.split_lock {
                                    let other = this.split_slot(side.other());
                                    if other != slot {
                                        let ototal = this.tabs[other]
                                            .pdf
                                            .as_ref()
                                            .map(|p| p.pages)
                                            .unwrap_or(0);
                                        if ototal > 0 && this.tabs[other].fit {
                                            let ocur = this.tabs[other].pdf_page;
                                            let onext = (ocur as isize + delta as isize)
                                                .clamp(0, ototal as isize - 1)
                                                as usize;
                                            this.tabs[other].pdf_page = onext;
                                            this.tabs[other].pdf_scroll = 0.0;
                                            this.tabs[other].pan =
                                                point(px(0.), px(0.));
                                        }
                                    }
                                }
                                cx.notify();
                            }
                        }
                    } else {
                        this.wheel_acc = 0.0;
                        if let Some(st) = this.tabs[slot].pdf.clone() {
                            let (_, total_h) = pdf_cont_layout(
                                &st.page_sizes,
                                this.tabs[slot].zoom,
                                side_w,
                                pane_h,
                                this.tabs[slot].rot,
                            );
                            let (lo, hi) = pdf_scroll_bounds(total_h, pane_h);
                            this.tabs[slot].pdf_scroll =
                                (this.tabs[slot].pdf_scroll - dy * 56.0)
                                    .clamp(lo, hi);
                            if this.split_lock {
                                let other = this.split_slot(side.other());
                                if other != slot {
                                    if let Some(ost) = this.tabs[other].pdf.clone() {
                                        let (_, ototal) = pdf_cont_layout(
                                            &ost.page_sizes,
                                            this.tabs[other].zoom,
                                            other_w,
                                            pane_h,
                                            this.tabs[other].rot,
                                        );
                                        let (olo, ohi) = pdf_scroll_bounds(ototal, pane_h);
                                        this.tabs[other].pdf_scroll =
                                            (this.tabs[other].pdf_scroll - dy * 56.0)
                                                .clamp(olo, ohi);
                                    }
                                }
                            }
                            cx.notify();
                        }
                    }
                } else {
                    this.wheel_acc = 0.0;
                    let factor = (1.0 + dy * 0.12).clamp(0.5, 2.0);
                    this.zoom_slot_by_at(slot, side_w, pane_h, factor, Some((lx, ly)), cx);
                    if this.split_lock {
                        let other = this.split_slot(side.other());
                        if other != slot {
                            let axo = (other_w / 2.0 + (lx - side_w / 2.0)).clamp(0.0, other_w);
                            let ayo = ly.clamp(0.0, pane_h);
                            this.zoom_slot_by_at(
                                other,
                                other_w,
                                pane_h,
                                factor,
                                Some((axo, ayo)),
                                cx,
                            );
                        }
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    this.blur_inputs(cx);
                    this.context_submenu = None;
                    this.context_menu =
                        Some((f32::from(event.position.x), f32::from(event.position.y)));
                    cx.notify();
                }),
            )
    }
}

/// 设置行：左侧标签，右侧控件
fn setting_row(pal: crate::theme::Palette, label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(40.))
        .px(px(12.))
        .border_b_1()
        .border_color(pal.hairline)
        .child(div().text_size(px(11.5)).text_color(pal.ink_muted).child(label))
        .child(control)
}

fn fmt_update_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// 两选一分段控件

fn fit_scale(sw: f32, sh: f32, iw: f32, ih: f32) -> f32 {
    if iw <= 0.0 || ih <= 0.0 {
        return 1.0;
    }
    (sw / iw).min(sh / ih)
}

/// PDF 连续滚动时页与页之间的间隔（逻辑像素）
const PDF_PAGE_GAP: f32 = 18.0;

/// 计算 PDF 连续纵向排版：每页 (top, 宽, 高)，以及总内容高度。
/// 每页 100% 宽度按 96 DPI 从 pt 换算成逻辑像素，再乘缩放倍数；页与页之间留固定间隔。
fn pdf_cont_layout(
    page_sizes: &[(f32, f32)],
    zoom: f32,
    stage_w: f32,
    stage_h: f32,
    rot: u16,
) -> (Vec<(f32, f32, f32)>, f32) {
    let rot = ((rot % 360) / 90) * 90;
    let swap = rot == 90 || rot == 270;
    let mut out = Vec::with_capacity(page_sizes.len());
    let mut y = PDF_PAGE_GAP;
    for &(pw, ph) in page_sizes {
        let pw = pw.max(1.0);
        let ph = ph.max(1.0);
        let bw = crate::pdf::display_width_for_points(pw) as f32;
        let bh = (bw * ph / pw).round().max(1.0);
        let (base_w, base_h) = if swap { (bh, bw) } else { (bw, bh) };
        let w = base_w * zoom;
        let h = base_h * zoom;
        out.push((y, w, h));
        y += h + PDF_PAGE_GAP;
    }
    let total = y;
    if stage_h > 1.0 && total < stage_h {
        let shift = (stage_h - total) * 0.5;
        for b in out.iter_mut() {
            b.0 += shift;
        }
        return (out, stage_h);
    }
    let _ = stage_w;
    (out, total)
}

/// 计算 PDF 连续纵向排版：每页 (top, 宽, 高)，以及总内容高度。
/// 每页宽度按「屏幕光栅化像素宽 × 缩放倍数」算，页与页之间留固定间隔；
/// 支持视图旋转，内容比视口矮时垂直居中。

/// 通道按钮的稳定 id（gpui 要求 'static）
fn chan_id(ch: viewer::Channel) -> &'static str {
    match ch {
        viewer::Channel::Rgb => "ch-rgb",
        viewer::Channel::Red => "ch-r",
        viewer::Channel::Green => "ch-g",
        viewer::Channel::Blue => "ch-b",
        viewer::Channel::Gray => "ch-gray",
    }
}

/// 直方图：用 canvas 直接画方块，不做 48 个 div
///
/// 之前用 flex 摆 48 根柱子，行高会被柱子的 min-height 撑开、柱子之间还会露出缝，
/// 看起来像一排虚线；这里改成按 bounds 精确铺 quad，行高、基线、柱宽都自己算。
fn hist_element(
    rows: Vec<(Vec<u32>, gpui::Rgba)>,
    max: u32,
    pal: crate::theme::Palette,
) -> impl IntoElement {
    let n = rows.len().max(1) as f32;
    const TRACK: f32 = 13.0;
    const GAP: f32 = 3.0;
    let height = TRACK * n + GAP * (n - 1.0);
    let base = pal.hairline;
    gpui::canvas(
        move |bounds, _w, _app| {
            let mut quads: Vec<(gpui::Bounds<Pixels>, gpui::Rgba)> = Vec::new();
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let mx = max.max(1) as f32;
            for (i, (data, color)) in rows.iter().enumerate() {
                let top = oy + i as f32 * (TRACK + GAP);
                let bottom = top + TRACK;
                // 基线
                quads.push((
                    gpui::Bounds::new(point(px(ox), px(bottom - 1.0)), gpui::size(px(w), px(1.0))),
                    base,
                ));
                if data.is_empty() || w <= 0.0 {
                    continue;
                }
                let bw = w / data.len() as f32;
                for (j, v) in data.iter().enumerate() {
                    let f = (*v as f32 / mx).clamp(0.0, 1.0);
                    if f <= 0.0 {
                        continue;
                    }
                    let bh = ((TRACK - 1.0) * f).max(0.6);
                    quads.push((
                        gpui::Bounds::new(
                            point(px(ox + bw * j as f32), px(bottom - 1.0 - bh)),
                            gpui::size(px(bw.max(1.0)), px(bh)),
                        ),
                        *color,
                    ));
                }
            }
            quads
        },
        move |_bounds, quads, window, _app| {
            for (b, c) in quads {
                window.paint_quad(gpui::fill(b, c));
            }
        },
    )
    .w_full()
    .h(px(height))
}

/// 动图控制条上的图标种类
#[derive(Clone, Copy)]
enum AnimIcon {
    Prev,
    Play,
    Pause,
    Next,
}

/// 画面控制图标：用路径 / 小方块自己画。
/// 不用 ⏮ ⏸ ⏭ 这些字符——Windows 字体回退会把它们当 emoji 渲染成蓝色方块。
fn anim_icon(icon: AnimIcon) -> impl IntoElement {
    gpui::canvas(
        move |_bounds, _w, _app| {},
        move |bounds, (), window, _app| {
            let col = gpui::rgb(0xffffff);
            let ox = bounds.origin.x;
            let oy = bounds.origin.y;
            match icon {
                AnimIcon::Play => icon_poly(window, ox, oy, col, &[(8.0, 5.5), (15.0, 10.0), (8.0, 14.5)]),
                AnimIcon::Pause => {
                    icon_bar(window, ox, oy, col, 7.0, 5.5, 2.2, 9.0);
                    icon_bar(window, ox, oy, col, 10.8, 5.5, 2.2, 9.0);
                }
                AnimIcon::Prev => {
                    icon_bar(window, ox, oy, col, 6.0, 5.5, 1.8, 9.0);
                    icon_poly(window, ox, oy, col, &[(14.0, 5.5), (14.0, 14.5), (8.0, 10.0)]);
                }
                AnimIcon::Next => {
                    icon_poly(window, ox, oy, col, &[(6.0, 5.5), (6.0, 14.5), (12.0, 10.0)]);
                    icon_bar(window, ox, oy, col, 12.2, 5.5, 1.8, 9.0);
                }
            }
        },
    )
    .size(px(20.))
}

/// 在画布坐标 (ox, oy) 为原点的 20×20 区域里填一块多边形
fn icon_poly(window: &mut Window, ox: Pixels, oy: Pixels, col: gpui::Rgba, pts: &[(f32, f32)]) {
    let mut pb = gpui::PathBuilder::fill();
    pb.move_to(point(ox + px(pts[0].0), oy + px(pts[0].1)));
    for &(x, y) in &pts[1..] {
        pb.line_to(point(ox + px(x), oy + px(y)));
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, col);
    }
}

/// 在画布坐标 (ox, oy) 为原点的 20×20 区域里填一个小方块
#[allow(clippy::too_many_arguments)]
fn icon_bar(window: &mut Window, ox: Pixels, oy: Pixels, col: gpui::Rgba, x: f32, y: f32, w: f32, h: f32) {
    let b = gpui::Bounds::new(point(ox + px(x), oy + px(y)), gpui::size(px(w), px(h)));
    window.paint_quad(gpui::fill(b, col));
}

/// 动图控制条上的小按钮：20×20 圆形热区，白色图标，悬浮时亮一层底
fn anim_ctl(
    id: &'static str,
    icon: AnimIcon,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(26.))
        .rounded(px(13.))
        .cursor_pointer()
        .hover(|s| s.bg(gpui::rgba(0xffffff30)))
        .on_click(on_click)
        .child(anim_icon(icon))
}

impl Drop for Velo {
    fn drop(&mut self) {
        if let Some(c) = &self.update_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(c) = &self.ocr_model_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(c) = &self.ocr_translate_cancel {
            c.store(true, Ordering::SeqCst);
        }
    }
}

impl Render for Velo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.did_focus {
            self.did_focus = true;
            window.focus(&self.focus, cx);
        }
        if self.bounds_sub.is_none() {
            self.save_window_state(window);
            self.bounds_sub = Some(cx.observe_window_bounds(window, |this, window, _cx| {
                this.save_window_state(window);
            }));
        }
        if !self.update_auto_started {
            self.update_auto_started = true;
            if self.auto_update {
                self.schedule_auto_update_check(cx);
            }
        }
        let pal = palette(self.mode);
        let dark = self.mode == Mode::Dark;
        self.dpr = window.scale_factor().max(1.0);
        window.set_window_title(&self.title());

        // 动图：播放前先把所有帧的 GPUI 图像资源预热完成。
        // GPUI 的 Image 是异步解码/上传的，若边播边加载，首轮每张新帧都会
        // 在就绪前闪出一帧空白；全部就绪后再启动播放循环即可保持顺滑。
        let active_slot = self.active.min(self.tabs.len().saturating_sub(1));
        let mut start_anim_after_preload = false;
        if let Some(tab) = self.tabs.get_mut(active_slot) {
            if let Some(a) = tab.anim.as_mut() {
                if !a.preloaded && !a.frames.is_empty() {
                    let mut all_ready = true;
                    for f in &a.frames {
                        if f.clone().use_render_image(window, cx).is_none() {
                            all_ready = false;
                        }
                    }
                    if all_ready {
                        a.preloaded = true;
                        start_anim_after_preload = !tab.paused;
                    }
                }
            }
        }
        if start_anim_after_preload {
            self.kick_anim(cx);
        }

        // 预加载相邻图片：当前图解码完成后在后台提前解码下一张，切换时无需再等整张大图解码
        self.maintain_prefetch(window, cx);

        let tabs_mode = self.open_mode == OpenMode::Tabs;
        let vp = window.viewport_size();
        // PDF 文档模式：左侧停靠目录/书签栏，画布从它的右边开始
        let pdf_doc = self.cur().pdf.clone();
        let pdf_active = pdf_doc.is_some();
        let pdf_snap = self.cur().pdf.as_ref().map(|p| {
            (
                p.pages,
                p.outline.clone(),
                p.version.clone(),
                p.title.clone(),
                p.page_sizes.clone(),
            )
        });
        let show_pdf_sidebar = pdf_active && self.pdf_sidebar_open;
        let sidebar_w = if show_pdf_sidebar {
            crate::PDF_SIDEBAR_W
        } else {
            0.0
        };
        let full_stage_w = (f32::from(vp.width) - sidebar_w - crate::STAGE_INSET_X).max(1.0);
        if self.split_on && self.split_other >= self.tabs.len() {
            self.split_other = self.tabs.len().saturating_sub(1);
        }
        if self.split_on && self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        // 分栏时按 split_ratio 分配左右宽度，聚焦侧可视区域使用自身宽度
        let split_left_w = (full_stage_w * self.split_ratio.clamp(0.18, 0.82))
            .clamp(1.0, (full_stage_w - 1.0).max(1.0));
        let split_right_w = (full_stage_w - split_left_w).max(1.0);
        let pane_w = if self.split_on && !self.tabs.is_empty() {
            if matches!(self.split_focus, SplitSide::Left) {
                split_left_w
            } else {
                split_right_w
            }
        } else {
            full_stage_w
        };
        let stage_w = pane_w;
        let stage_h = (f32::from(vp.height)
            - crate::TITLEBAR_H
            - crate::BOTTOMBAR_H
            - crate::STAGE_INSET_Y)
            .max(1.0);
        self.stage_size = (stage_w, stage_h);
        let fit = self.cur().fit;
        let zoom = self.cur().zoom;
        let pan = self.cur().pan;
        let rot = self.cur().rot;
        // PDF 连续滚动：非适应视图下所有页纵向堆叠，滚动查看页与页衔接
        let pdf_cont = pdf_active && !fit;
        let mut pdf_cont_snap: Option<(Vec<(f32, f32, f32)>, f32, f32)> = None;
        if pdf_cont {
            if let Some(st) = &pdf_doc {
                let (boxes, total_h) = pdf_cont_layout(&st.page_sizes, zoom, stage_w, stage_h, rot);
                let (scroll_min, scroll_max) = pdf_scroll_bounds(total_h, stage_h);
                let (scroll, mut best, old_page) = {
                    let tab = self.cur_mut();
                    // 拖动画布时可自由移出窗口：这里保留原始偏移，不再强行拉回文档范围；
                    // 滚轮 / 翻页 / 跳转等操作仍按 scroll_min..scroll_max 正常滚动。
                    let scroll = tab.pdf_scroll;
                    let old_page = tab.pdf_page.min(boxes.len().saturating_sub(1));
                    (scroll, old_page, old_page)
                };
                let mut best_vis = -1.0_f32;
                for (i, b) in boxes.iter().enumerate() {
                    let top = b.0;
                    let bot = b.0 + b.2;
                    let vis = (bot.min(scroll + stage_h) - top.max(scroll)).max(0.0);
                    if vis > best_vis {
                        best_vis = vis;
                        best = i;
                    }
                }
                if best_vis <= 0.0 {
                    best = old_page;
                }
                self.cur_mut().pdf_page = best;
                let _w_page = boxes.get(best).map(|b| b.1).unwrap_or(0.0);
                self.pdf_min_scroll = scroll_min;
                self.pdf_max_scroll = scroll_max;
                pdf_cont_snap = Some((boxes, scroll, scroll_max));
            }
        } else {
            self.pdf_min_scroll = 0.0;
            self.pdf_max_scroll = 0.0;
        }
        let pdf_page = self.cur().pdf_page;
        let slot = self.active.min(self.tabs.len().saturating_sub(1));
        let dpr = self.dpr.max(1.0);
        // PDF 页面位图始终按「当前实际显示尺寸 × DPI」调用 PDFium 光栅化：
        // 缩小视图也按较小目标尺寸重新抗锯齿绘制，放大则提高目标尺寸；已缓存的旧图
        // 在后台重绘完成前继续作为过渡显示，因此不会出现矢量字锐、位图/文字发虚不一致。
        if pdf_active {
            if let Some(st) = pdf_doc.clone() {
                self.ensure_pdf_text_page(slot, st.clone(), pdf_page, cx);
                let mut targets: Vec<(usize, u32)> = Vec::new();
                if pdf_cont {
                    if let Some((boxes, scroll, _)) = pdf_cont_snap.as_ref() {
                        // 只光栅化当前视口里的页（前后各预取半屏），不再加载整本 PDF。
                        for (i, b) in boxes.iter().enumerate() {
                            let top = b.0 - *scroll;
                            if top + b.2 < -stage_h * 0.5 || top > stage_h * 1.5 {
                                continue;
                            }
                            // 超过整页光栅上限的超高倍缩放交给视口局部渲染，避免申请巨型整页位图
                            if b.1 * dpr > st.max_render_width_rot(i, rot) * 1.02 {
                                continue;
                            }
                            targets.push((i, pdf_target_width_for(&st, i, rot, b.1, dpr)));
                        }
                    }
                } else {
                    let pages = st.pages;
                    let cur = pdf_page.min(pages.saturating_sub(1));
                    let mut pages_to_show = vec![cur];
                    if cur + 1 < pages {
                        pages_to_show.push(cur + 1);
                    }
                    if cur > 0 {
                        pages_to_show.push(cur - 1);
                    }
                    if cur + 2 < pages {
                        pages_to_show.push(cur + 2);
                    }
                    for p in pages_to_show {
                        let (dw0, dh0) = st.display_size_for_rot(p, rot);
                        let (dw0, dh0) = (dw0.max(1) as f32, dh0.max(1) as f32);
                        let sc = fit_scale(stage_w, stage_h, dw0, dh0).max(0.01);
                        let target = pdf_target_width_for(&st, p, rot, dw0 * sc, dpr);
                        targets.push((p, target));
                    }
                }
                self.ensure_pdf_pages(slot, st, &targets, cx);
                // 滚动经过的页只保留当前页附近一小窗，避免连续翻看得越久内存越高。
                self.evict_pdf_pages_around(slot, pdf_page, &targets);
            }
        }
        if self.split_on && self.tabs.len() > 1 {
            // 分栏对比时左右两侧各有独立宽度与滚动位置，两侧可见的 PDF 页都要按需渲染。
            let sides = [
                (self.split_slot(SplitSide::Left), split_left_w),
                (self.split_slot(SplitSide::Right), split_right_w),
            ];
            for (s_slot, s_w) in sides {
                let (st_opt, fit_s, zoom_s, scroll_raw, rot_s, page_s) =
                    match self.tabs.get(s_slot) {
                        Some(t) => (t.pdf.clone(), t.fit, t.zoom, t.pdf_scroll, t.rot, t.pdf_page),
                        None => continue,
                    };
                let Some(st) = st_opt else { continue };
                if fit_s {
                    // 适应视图下分栏每页单独显示，当前页及相邻页按分栏宽度光栅化
                    let pages = st.pages;
                    let cur_p = page_s.min(pages.saturating_sub(1));
                    self.ensure_pdf_text_page(s_slot, st.clone(), cur_p, cx);
                    let mut targets = Vec::new();
                    let mut list = vec![cur_p];
                    if cur_p + 1 < pages {
                        list.push(cur_p + 1);
                    }
                    if cur_p > 0 {
                        list.push(cur_p - 1);
                    }
                    for p in list {
                        let (dw0, dh0) = st.display_size_for_rot(p, rot_s);
                        let (dw0, dh0) = (dw0.max(1) as f32, dh0.max(1) as f32);
                        let sc = fit_scale(s_w, stage_h, dw0, dh0).max(0.01);
                        targets.push((
                            p,
                            pdf_target_width_for(&st, p, rot_s, dw0 * sc, dpr),
                        ));
                    }
                    self.ensure_pdf_pages(s_slot, st, &targets, cx);
                    self.evict_pdf_pages_around(s_slot, cur_p, &targets);
                    continue;
                }
                let (s_boxes, _s_total) =
                    pdf_cont_layout(&st.page_sizes, zoom_s, s_w, stage_h, rot_s);
                let s_scroll = scroll_raw;
                let view_bot = s_scroll + stage_h;
                let mut best = 0usize;
                let mut best_vis = -1.0_f32;
                let mut vis_pages = Vec::new();
                for (i, b) in s_boxes.iter().enumerate() {
                    if b.0 + b.2 < s_scroll - stage_h * 0.5 {
                        continue;
                    }
                    if b.0 > view_bot + stage_h * 0.5 {
                        break;
                    }
                    let vis = (b.0 + b.2).min(view_bot) - b.0.max(s_scroll);
                    if vis > best_vis {
                        best_vis = vis;
                        best = i;
                    }
                    if b.1 * dpr <= st.max_render_width_rot(i, rot_s) * 1.02 {
                        vis_pages.push((i, pdf_target_width_for(&st, i, rot_s, b.1, dpr)));
                    }
                }
                self.ensure_pdf_text_page(s_slot, st.clone(), best, cx);
                self.ensure_pdf_pages(s_slot, st, &vis_pages, cx);
                self.evict_pdf_pages_around(s_slot, best, &vis_pages);
            }
        }
        let mut pdf_crop_snap: Vec<Option<PdfCropRender>> = Vec::new();
        // 连续滚动：超过整页上限的超高倍缩放改走视口局部重光栅化
        // （只渲染当前窗口可见的页面区域，4000% 也保持物理像素清晰）。
        if pdf_cont {
            if let (Some(st), Some((boxes, scroll, _))) =
                (pdf_doc.as_ref(), pdf_cont_snap.as_ref())
            {
                let target_scale = zoom * dpr;
                if st.needs_viewport_crop_rot(pdf_page, target_scale, rot) {
                    // 拖动过程中先保留上一块高清局部图随页面移动，避免每帧重渲染被反复取消；
                    // 松开鼠标后的下一帧再按新视口重渲染，出图更快也更稳定。
                    if !self.dragging {
                        self.ensure_pdf_crops(
                            slot,
                            st.clone(),
                            boxes,
                            *scroll,
                            f32::from(pan.x),
                            stage_w,
                            stage_h,
                            cx,
                        );
                    }
                } else {
                    self.clear_pdf_crops(slot);
                }
            }
        } else if pdf_active {
            self.clear_pdf_crops(slot);
        }
        if pdf_active {
            pdf_crop_snap = self.cur().pdf_crops.clone();
        }
        let pdf_pages_snap: Vec<Option<Arc<gpui::RenderImage>>> = if pdf_active {
            self.cur()
                .pdf_pages
                .iter()
                .map(|o| o.as_ref().map(|p| p.image.clone()))
                .collect()
        } else {
            Vec::new()
        };

        let loaded_snapshot = self
            .cur()
            .loaded
            .as_ref()
            .map(|l| (l.width, l.height, l.format, l.bytes, l.image.clone()));
        let tiled_src = self
            .cur()
            .loaded
            .as_ref()
            .and_then(|l| l.tiled.clone());
        let loading_snap = self.cur().loading;
        // PDF 搜索高亮快照（只在 PDF 模式下复制）
        let search_hits_snap: Vec<SearchHit> = if pdf_active {
            let rot_h = self.cur().rot;
            self.search_hits
                .iter()
                .map(|h| SearchHit {
                    page: h.page,
                    rects: h
                        .rects
                        .iter()
                        .map(|&r| pdf_rect_display(r, rot_h))
                        .collect(),
                })
                .collect()
        } else {
            Vec::new()
        };
        let search_pos_snap = self.search_pos;
        // OCR 覆盖层快照：只在当前标签、当前旋转与面板可见时显示
        let cur_tab_uid = self.cur().uid;
        let ocr_overlay_snap: Option<OcrOverlaySnap> =
            if self.ocr_overlay_on && !self.split_on && !self.settings_open {
                let cur_path = self.cur().path.clone();
                self.ocr_overlay
                    .clone()
                    .filter(|o| o.tab_uid == cur_tab_uid && o.path == cur_path && o.rot == rot)
            } else {
                None
            };
        let ocr_sel_rects_snap: Vec<[f32; 4]> = ocr_overlay_snap
            .as_ref()
            .map(|ov| self.ocr_sel_rects_for_page(ov))
            .unwrap_or_default();
        // 图片编辑会话快照（裁切框、预览与工作尺寸）
        let edit_snap = self.cur().edit.as_ref().map(|e| {
            (
                e.preview.clone(),
                e.ewidth,
                e.eheight,
                e.crop_mode,
                e.crop,
                e.dirty,
            )
        });
        let edit_active = edit_snap.is_some();
        let edit_crop_active = edit_snap.as_ref().is_some_and(|e| e.3);
        if !pdf_active {
            self.pdf_hover_text = false;
        }
        self.edit_view = None;
        let pdf_side_tab = self.pdf_side_tab;
        // 缩略图侧栏跟随当前页自动滚动：只在当前页变化 / 刚切到缩略图页时滚动
        if show_pdf_sidebar && pdf_side_tab == PdfSideTab::Thumbnails {
            let doc_id = pdf_doc.as_ref().map(|p| p.id).unwrap_or(0);
            let key = (doc_id, pdf_page);
            if self.thumb_auto_page != Some(key) {
                self.thumb_auto_page = Some(key);
                self.thumbs_scroll.scroll_to_item(pdf_page);
            }
            if let Some(st) = pdf_doc.clone() {
                let pages = st.pages;
                let start = pdf_page.saturating_sub(4);
                let end = (pdf_page + 8).min(pages);
                for i in start..end {
                    self.ensure_pdf_thumb_page(slot, st.clone(), i, cx);
                }
            }
        } else {
            self.thumb_auto_page = None;
        }
        let pdf_sel_snaps: Vec<Vec<[f32; 4]>> = if pdf_active {
            let n = pdf_snap.as_ref().map(|s| s.0).unwrap_or(0);
            (0..n).map(|i| self.pdf_sel_rects_for_page(i)).collect()
        } else {
            Vec::new()
        };
        let thumbs_scroll = self.thumbs_scroll.clone();
        let pdf_thumbs = if show_pdf_sidebar && pdf_side_tab == PdfSideTab::Thumbnails {
            self.cur().thumbs.clone()
        } else {
            Vec::new()
        };
        let pdf_bookmarks = if show_pdf_sidebar && pdf_side_tab == PdfSideTab::Bookmarks {
            self.cur().pdf_bookmarks.clone()
        } else {
            Vec::new()
        };
        let index = self.cur().index;
        let sib_len = self.cur().siblings.len();
        let error = self.cur().error.clone();
        let rot = self.cur().rot;
        let chan = self.cur().chan;
        // 大图打开时只读文件头拿基础信息；等图片信息栏展开后，再在后台补齐直方图
        if self.info_open && !pdf_active && !edit_active {
            if let Some(tab) = self.tabs.get(self.active.min(self.tabs.len() - 1)) {
                if tab.loaded.is_some() && !tab.loading {
                    if let Some(st) = &tab.stats {
                        if st.hist_max == 0 {
                            let key = (tab.uid, tab.load_gen);
                            if self.hist_job_key != Some(key) {
                                if let Some(path) = tab.path.clone() {
                                    self.hist_job_key = Some(key);
                                    let uid = tab.uid;
                                    let gen = tab.load_gen;
                                    cx.spawn(async move |this, cx| {
                                        let res = cx
                                            .background_executor()
                                            .spawn(async move {
                                                viewer::compute_histogram_for_path(&path)
                                            })
                                            .await;
                                        if let Some((hist, hist_gray, hist_max)) = res {
                                            let _ = this.update(cx, |this, cx| {
                                                if let Some(tab) = this
                                                    .tabs
                                                    .iter_mut()
                                                    .find(|t| t.uid == uid && t.load_gen == gen)
                                                {
                                                    if let Some(st) = tab.stats.as_mut() {
                                                        st.hist = hist;
                                                        st.hist_gray = hist_gray;
                                                        st.hist_max = hist_max;
                                                    }
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    })
                                    .detach();
                                }
                            }
                        }
                    }
                }
            }
        }
        let stats_snap = self.cur().stats.clone();
        // 动图：当前帧直接取预解码好的那一张；旋转 / 通道一开就退回静态首帧
        let anim_total = self.cur().anim.as_ref().map(|a| a.frames.len());
        let anim_kind = self.cur().anim.as_ref().map(|a| a.kind);
        let anim_capable = anim_total.is_some() && rot == 0 && chan == viewer::Channel::Rgb;
        let anim_paused = self.cur().paused;
        let anim_running = anim_capable && !anim_paused;
        let anim_frame = self.cur().frame;
        let anim_img = if anim_capable {
            self.cur()
                .anim
                .as_ref()
                .and_then(|a| a.frames.get(anim_frame % a.frames.len().max(1)))
                .cloned()
        } else {
            None
        };
        // 旋转 / 通道处理后的那张图（没改过就是原图）；没命中缓存时这里只会发起后台任务，不等结果
        let paint = if anim_img.is_some() {
            anim_img
        } else {
            self.view_img(cx)
        };
        // 后台还在算旋转 / 通道：界面给个「处理中」提示
        let view_busy = self.cur().view_req.is_some();

        let (iw, ih) = (loaded_snapshot.as_ref().map(|l| l.0 as f32).unwrap_or(0.0), loaded_snapshot.as_ref().map(|l| l.1 as f32).unwrap_or(0.0));
        // 转 90 / 270 时长宽互换，适应比例和显示框都按换过之后的算
        let (vw, vh) = if rot == 90 || rot == 270 {
            (ih, iw)
        } else {
            (iw, ih)
        };
        let fs = fit_scale(stage_w, stage_h, vw, vh);
        self.last_fit_scale = fs;
        let scale = if fit { fs } else { zoom };
        let pct = format!("{:.0}%", (scale * 100.0).max(1.0));
        // 大图分块渲染：确保概览贴图（按旋转 / 通道缓存）存在，供主视图与鸟瞰图共用
        let tiled_overview_snap: Option<Arc<gpui::RenderImage>> = if let Some(src) = &tiled_src {
            let slot_now = self.active.min(self.tabs.len().saturating_sub(1));
            self.ensure_tiled_overview(slot_now, src, rot, chan)
        } else {
            None
        };

        // ---------- 左侧：单文件显示「文件名 + 格式」，标签栏模式多图才展开标签 ----------
        let show_tab_bar = tabs_mode && self.tabs.len() > 1;
        let mut tabs_area = div()
            .flex()
            .flex_1()
            .h_full()
            .min_w(px(0.))
            .items_center()
            .gap(px(2.))
            .overflow_hidden()
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _w, cx| {
                let (dx_px, dy_px): (f32, f32) = match event.delta {
                    ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
                    ScrollDelta::Lines(p) => (p.x * 36.0, p.y * 36.0),
                };
                let d = if dx_px.abs() > 0.01 { dx_px } else { dy_px };
                if d.abs() <= 0.01 {
                    return;
                }
                let max = f32::from(this.tab_scroll.max_offset().x);
                if max <= 0.5 {
                    return;
                }
                let cur = f32::from(this.tab_scroll.offset().x);
                let next = (cur + d).clamp(-max, 0.0);
                if (next - cur).abs() > 0.01 {
                    this.tab_scroll.set_offset(point(px(next), px(0.0)));
                }
                cx.stop_propagation();
                cx.notify();
            }));
        if show_tab_bar {
            // 标签可横向滚动：标签太多时右侧渐隐提示后面还有，滚轮可横向滚动点选被遮挡的标签
            let max_tab_w = (f32::from(vp.width) - 540.0).max(120.0);
            let mut strip = div()
                .id("tab-strip")
                .flex()
                .items_center()
                .gap(px(2.))
                .h_full()
                .max_w(px(max_tab_w))
                .min_w(px(0.))
                .flex_shrink_1()
                .overflow_x_scroll()
                .track_scroll(&self.tab_scroll);
            let split_pair = if self.split_on && self.tabs.len() > 1 {
                let li = self.split_slot(SplitSide::Left);
                let ri = self.split_slot(SplitSide::Right);
                if li != ri {
                    Some((li, ri))
                } else {
                    None
                }
            } else {
                None
            };
            let pair_pos = split_pair.map(|(a, b)| a.min(b));
            for i in 0..self.tabs.len() {
                if let Some((li, ri)) = split_pair {
                    if i == li || i == ri {
                        if Some(i) == pair_pos {
                            // 分栏中的两个文件在标签栏合成一个带中线的左右双半标签，直观表示当前并排对比
                            let mut group = div()
                                .id("tab-split-pair")
                                .flex()
                                .flex_none()
                                .items_center()
                                .h(px(26.))
                                .rounded(px(7.))
                                .border_1()
                                .border_color(pal.border)
                                .bg(pal.pane_alt)
                                .overflow_hidden();
                            for (k, side) in [SplitSide::Left, SplitSide::Right].into_iter().enumerate()
                            {
                                let idx = if matches!(side, SplitSide::Left) { li } else { ri };
                                let t = &self.tabs[idx];
                                let focused_side = self.split_focus == side;
                                if k == 1 {
                                    group = group.child(
                                        div().flex_none().w(px(1.)).h(px(16.)).bg(pal.border),
                                    );
                                }
                                let mut half = div()
                                    .id(("tab-split-half", k))
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(5.))
                                    .h_full()
                                    .w(px(128.))
                                    .px(px(8.))
                                    .bg(if focused_side {
                                        pal.pane
                                    } else {
                                        pal.pane.opacity(0.0)
                                    })
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover))
                                    .tip(
                                        format!(
                                            "分栏{}：{}（点击聚焦）",
                                            if matches!(side, SplitSide::Left) {
                                                "左侧"
                                            } else {
                                                "右侧"
                                            },
                                            t.name()
                                        ),
                                        dark,
                                    )
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                        this.select_tab(idx, cx);
                                    }))
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(6.))
                                            .rounded(px(3.))
                                            .bg(if t.path.is_some() {
                                                fmt_color(&t.ext())
                                            } else {
                                                pal.ink_faint
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .text_size(px(10.5))
                                            .text_color(if focused_side {
                                                pal.ink
                                            } else {
                                                pal.ink_muted
                                            })
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(t.name()),
                                    );
                                if self.tabs.len() > 1 {
                                    half = half.child(
                                        div()
                                            .id(("tab-split-close", k))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(18.))
                                            .rounded(px(5.))
                                            .text_size(px(9.5))
                                            .text_color(pal.ink_faint)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.active).text_color(pal.ink))
                                            .tip(format!("关闭 {}", t.name()), dark)
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, _w, cx| {
                                                    cx.stop_propagation();
                                                    this.close_tab(idx, cx);
                                                },
                                            ))
                                            .child("✕"),
                                    );
                                }
                                group = group.child(half);
                            }
                            strip = strip.child(group);
                        }
                        continue;
                    }
                }
                let t = &self.tabs[i];
                let active = i == self.active;
                let tint = fmt_color(&t.ext());
                let show_close = self.tabs.len() > 1;
                let mut chip = div()
                    .id(("tab", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .h(px(26.))
                    .px(px(8.))
                    .max_w(px(170.))
                    .rounded(px(7.))
                    .bg(if active { pal.pane } else { pal.pane.opacity(0.0) })
                    .border_1()
                    .border_color(if active { pal.border } else { pal.pane.opacity(0.0) })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.hover))
                    .tip(format!("切换到 {}", t.name()), dark)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.select_tab(i, cx);
                    }))
                    .child(
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded(px(3.))
                            .bg(if t.path.is_some() { tint } else { pal.ink_faint }),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .text_size(px(11.))
                            .text_color(if active { pal.ink } else { pal.ink_muted })
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(t.name()),
                    );
                if show_close {
                    chip = chip.child(
                        div()
                            .id(("tab-close", i))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded(px(5.))
                            .text_size(px(9.5))
                            .text_color(pal.ink_faint)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.active).text_color(pal.ink))
                            .tip(format!("关闭 {}", t.name()), dark)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                this.close_tab(i, cx)
                            }))
                            .child("✕"),
                    );
                }
                strip = strip.child(chip);
            }
            let scrolled = -f32::from(self.tab_scroll.offset().x);
            let max_scroll_x = f32::from(self.tab_scroll.max_offset().x);
            let mut tab_wrap = div()
                .relative()
                .flex()
                .items_center()
                .h_full()
                .min_w(px(0.))
                .flex_shrink_1()
                .child(strip);
            if scrolled > 0.5 {
                tab_wrap = tab_wrap.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(0.))
                        .h_full()
                        .w(px(24.))
                        .bg(gpui::linear_gradient(
                            90.0,
                            gpui::linear_color_stop(pal.ground, 1.0),
                            gpui::linear_color_stop(pal.ground.opacity(0.0), 0.0),
                        )),
                );
            }
            if max_scroll_x > 0.5 && scrolled < max_scroll_x - 1.0 {
                tab_wrap = tab_wrap.child(
                    div()
                        .absolute()
                        .right(px(0.))
                        .top(px(0.))
                        .h_full()
                        .w(px(32.))
                        .bg(gpui::linear_gradient(
                            90.0,
                            gpui::linear_color_stop(pal.ground.opacity(0.0), 0.0),
                            gpui::linear_color_stop(pal.ground, 1.0),
                        )),
                );
            }
            tabs_area = tabs_area.child(tab_wrap);
            tabs_area = tabs_area.child(
                c::icon_btn(pal, "tab-new", "+")
                    .tip("打开文件（新标签页，Ctrl+O）", dark)
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.open_dialog(cx))),
            );
        } else {
            // 只打开一个文件（或独立窗口模式）：显示文件名 + 格式徽标
            let cur_path = self.cur().path.clone();
            let ext_now = self.cur().ext();
            let fmt_badge = loaded_snapshot
                .as_ref()
                .map(|l| l.2.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    let e = ext_now.to_ascii_uppercase();
                    if e.is_empty() {
                        "FILE".to_string()
                    } else {
                        e
                    }
                });
            let file_name = cur_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string());
            let mut head = div()
                .flex()
                .items_center()
                .gap(px(7.))
                .min_w(px(0.))
                .flex_shrink_1();
            if let Some(name) = file_name {
                head = head
                    .child(
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded(px(3.))
                            .bg(fmt_color(&ext_now)),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_shrink_1()
                            .text_size(px(12.5))
                            .text_color(pal.ink)
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .h(px(18.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .rounded(px(5.))
                            .bg(pal.pane)
                            .border_1()
                            .border_color(pal.border)
                            .text_size(px(9.))
                            .text_color(pal.ink_muted)
                            .child(fmt_badge),
                    );
            } else {
                head = head.child(
                    div()
                        .text_size(px(12.))
                        .text_color(pal.ink_faint)
                        .child("Velo"),
                );
            }
            tabs_area = tabs_area.child(head);
            // 单文件时保留一个紧凑的「+」入口，打开第二张后自动切换成标签栏
            tabs_area = tabs_area.child(
                c::icon_btn(pal, "tab-new-single", "+")
                    .tip("打开另一个文件（多图时切换为标签栏，Ctrl+O）", dark)
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.open_dialog(cx))),
            );
        }
        // 标题栏空白区：双击最大化 / 还原；按住拖动才移动窗口
        tabs_area = tabs_area.child(
            div()
                .relative()
                .flex_1()
                .min_w(px(16.))
                .h_full()
                .bg(pal.ground)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &gpui::MouseDownEvent, window, _cx| {
                        // 自己判定双击，不依赖 gpui 的 click_count：
                        // 光标刚移动到位时中间会夹一条 mouse_move，gpui 会因此把计数重置成 1。
                        let now = Instant::now();
                        let is_double = this.tb_last_click.is_some_and(|(t, p)| {
                            now.duration_since(t).as_millis() < 450
                                && f32::from((event.position.x - p.x).abs()) < 8.0
                                && f32::from((event.position.y - p.y).abs()) < 8.0
                        });
                        if is_double {
                            this.tb_last_click = None;
                            this.tb_press = None;
                            crate::toggle_maximize(window);
                        } else {
                            this.tb_last_click = Some((now, event.position));
                            this.tb_press = Some(event.position);
                        }
                    }),
                ),
        );

        // ---------- 顶部右侧：搜索框 ----------
        let search_q = self.search_query.clone();
        let search_focused = self.search_focused;
        let search_busy_snap = self.search_busy;
        let search_no_result = self.search_kind != SearchKind::None
            && !self.search_dirty
            && !self.search_busy
            && self.search_hits.is_empty()
            && !search_q.trim().is_empty();
        let search_status: Option<String> = if search_busy_snap {
            Some("搜索中…".to_string())
        } else if search_no_result {
            Some("无结果".to_string())
        } else if !self.search_hits.is_empty() && !self.search_dirty {
            Some(format!("{}/{}", self.search_pos + 1, self.search_hits.len()))
        } else {
            None
        };
        let mut search_box = div()
            .id("search-box")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .w(px(218.))
            .h(px(28.))
            .px(px(6.))
            .rounded(px(8.))
            .bg(pal.pane)
            .border_1()
            .border_color(if search_focused { pal.accent } else { pal.border })
            .cursor_pointer()
            .tip(
                "搜索 PDF 内容或图片文件名：Enter 查找 / 下一个，Shift+Enter 上一个，Esc 退出",
                dark,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev: &gpui::MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    this.search_focused = true;
                    this.page_input = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("search-go")
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(px(4.))
                    .text_size(px(11.))
                    .text_color(pal.ink_faint)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.hover).text_color(pal.ink))
                    .tip("执行搜索（Enter）", dark)
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                        this.search_focused = true;
                        this.execute_search(false, cx);
                    }))
                    .child("⌕"),
            );
        let mut input_row = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .items_center()
            .overflow_hidden();
        if search_q.is_empty() && !search_focused {
            input_row = input_row.child(
                div()
                    .text_size(px(11.))
                    .text_color(pal.ink_faint)
                    .overflow_hidden()
                    .text_ellipsis()
                    .child("搜索 PDF 内容 / 文件名"),
            );
        } else {
            if !search_q.is_empty() {
                input_row = input_row.child(
                    div()
                        .flex_shrink_1()
                        .min_w(px(0.))
                        .text_size(px(11.5))
                        .text_color(pal.ink)
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(search_q.clone()),
                );
            }
            if search_focused {
                input_row = input_row.child(
                    div()
                        .flex_none()
                        .w(px(1.5))
                        .h(px(13.))
                        .ml(px(1.))
                        .rounded(px(1.))
                        .bg(pal.accent),
                );
            }
        }
        search_box = search_box.child(input_row);
        if let Some(st) = search_status {
            search_box = search_box.child(
                div()
                    .flex_none()
                    .text_size(px(9.5))
                    .text_color(if search_no_result { pal.danger } else { pal.ink_muted })
                    .child(st),
            );
        }
        if !search_q.is_empty() {
            search_box = search_box.child(
                div()
                    .id("search-clear")
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(px(4.))
                    .text_size(px(9.))
                    .text_color(pal.ink_faint)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.active).text_color(pal.ink))
                    .tip("清空搜索", dark)
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.search_clear(cx)))
                    .child("✕"),
            );
        }

        // ---------- 标题栏：应用图标 + 左侧标题/标签 + 搜索 + 右侧工具 + 窗口控制 ----------
        let mut titlebar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .h(px(crate::TITLEBAR_H))
            .px(px(10.))
            .bg(pal.ground)
            .child(
                img(self.app_icon.clone())
                    .flex_none()
                    .size(px(22.))
                    .rounded(px(5.)),
            )
            .child(tabs_area)
            .child(search_box);
        // 图片模式的编辑入口 + 打印按钮放在右上角搜索框 / 设置按钮左边
        if !pdf_active && loaded_snapshot.is_some() && !self.split_on {
            titlebar = titlebar.child(
                c::text_btn(pal, "tb-edit", if edit_active { "退出编辑" } else { "编辑" }, edit_active)
                    .tip(
                        if edit_active {
                            "退出编辑（未保存的修改将放弃，Esc）"
                        } else {
                            "编辑当前图片：裁切、旋转、翻转与保存"
                        },
                        dark,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                        this.search_focused = false;
                        this.toggle_edit(cx)
                    })),
            );
        }
        if loaded_snapshot.is_some() && !edit_active {
            titlebar = titlebar.child(
                c::icon_tile(pal, "tb-print", false)
                    .tip("打印当前文件（Ctrl+P）", dark)
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| this.print_current(window, cx),
                    ))
                    .child(c::icon_svg(c::ICO_PRINT, 15.0, pal.ink_muted)),
            );
            let ocr_running = self.ocr_ui.is_running();
            titlebar = titlebar.child(
                c::text_btn(
                    pal,
                    "tb-ocr",
                    if ocr_running { "识别中…" } else { "OCR" },
                    ocr_running || self.ocr_overlay_on,
                )
                .tip("识别当前图片 / PDF 当前页的文字（Ctrl+Shift+O）", dark)
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                    this.search_focused = false;
                    this.start_ocr_current(cx);
                })),
            );
        }
        let update_badge = self.update_state.has_badge();
        let settings_tip = match self.update_state.version() {
            Some(v) => format!("设置中心（Ctrl+,）· 发现新版本 v{v}"),
            None => "设置中心（Ctrl+,）".to_string(),
        };
        let titlebar = titlebar
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        c::icon_btn(pal, "tb-settings", "⚙")
                            .when(self.settings_open, |d| d.bg(pal.active).text_color(pal.ink))
                            .tip(settings_tip, dark)
                            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                this.search_focused = false;
                                this.settings_open = !this.settings_open;
                                cx.notify();
                            })),
                    )
                    .when(update_badge, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(4.))
                                .right(px(4.))
                                .size(px(6.))
                                .rounded(px(3.))
                                .bg(pal.danger),
                        )
                    }),
            )
            .child(
                c::win_button(pal, "win-min", "—", false)
                    .tip("最小化窗口", dark)
                    .on_click(|_: &ClickEvent, window: &mut Window, _: &mut App| {
                        window.minimize_window()
                    }),
            )
            .child(
                c::win_button(pal, "win-max", "▢", false)
                    .tip("最大化 / 还原窗口（双击标题栏同样有效）", dark)
                    .on_click(|_: &ClickEvent, window: &mut Window, _: &mut App| {
                        crate::toggle_maximize(window)
                    }),
            )
            .child(
                c::win_button(pal, "win-close", "✕", true)
                    .tip("关闭窗口", dark)
                    .on_click(|_: &ClickEvent, window: &mut Window, _: &mut App| {
                        window.remove_window()
                    }),
            );

        // ---------- 画布：全出血，直接顶到窗口四边（标题栏和底栏之间）----------
        let mut stage = div()
            .relative()
            .flex()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .items_center()
            .justify_center()
            .m(px(crate::STAGE_M))
            .bg(pal.stage)
            .rounded(px(crate::STAGE_RADIUS))
            .overflow_hidden();
        if self.split_on {
            let split_body = self.render_split_stage(split_left_w, split_right_w, stage_h, pal, cx);
            stage = stage.child(split_body);
        } else {
        let stage_grabbing = self.dragging || self.mm_drag;
        let pdf_hover_text = pdf_active && !edit_active && (self.pdf_selecting || self.pdf_hover_text);
        let stage_grab = !edit_active
            && !stage_grabbing
            && !pdf_hover_text
            && !fit
            && (pdf_active || self.cur().loaded.is_some());
        stage = stage
            .when(edit_active && edit_crop_active, |d| d.cursor_crosshair())
            .when(edit_active && !edit_crop_active, |d| d.cursor_default())
            .when(!edit_active && stage_grabbing, |d| d.cursor_grabbing())
            .when(!edit_active && !stage_grabbing && pdf_hover_text, |d| d.cursor_text())
            .when(!edit_active && !stage_grabbing && !pdf_hover_text && stage_grab, |d| d.cursor_grab())
            .when(
                !edit_active && !stage_grabbing && !pdf_hover_text && !stage_grab,
                |d| d.cursor_default(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _w, cx| {
                    let lx = f32::from(event.position.x) - sidebar_w;
                    let ly = f32::from(event.position.y) - crate::TITLEBAR_H;
                    this.blur_inputs(cx);
                    let slot_now = this.active.min(this.tabs.len().saturating_sub(1));
                    let (sw_now, sh_now) = this.stage_size;
                    if this.ocr_overlay_on
                        && this.ocr_selection_start(slot_now, sw_now, sh_now, lx, ly, cx)
                    {
                        return;
                    }
                    let ocr_page_active = this.ocr_overlay_on
                        && this
                            .ocr_overlay_hit_at(slot_now, sw_now, sh_now, lx, ly)
                            .is_some();
                    if this.cur().edit.is_some() {
                        this.edit_crop_mouse_down((lx, ly), cx);
                        return;
                    }
                    if this.cur().pdf.is_some() {
                        // PDF 模式：点在文字上选中文本；点在非文字区域按住左键直接拖动/平移画布
                        let slot = this.active.min(this.tabs.len().saturating_sub(1));
                        let (sw, sh) = this.stage_size;
                        let started = !ocr_page_active
                            && this.pdf_selection_start(slot, sw, sh, lx, ly, cx);
                        if !started && !this.cur().fit {
                            this.dragging = true;
                            this.pdf_hover_text = false;
                            this.drag_start = event.position;
                            this.pan_start = this.cur().pan;
                            this.drag_scroll_start = this.cur().pdf_scroll;
                            cx.notify();
                        }
                        return;
                    }
                    // 图片模式：双击在适应窗口与 1:1 之间切换，1:1 时聚焦在双击位置
                    let now = Instant::now();
                    let pos = event.position;
                    let uid = this.cur().uid;
                    let is_dbl = this.tab_last_click.is_some_and(|(t, p, u)| {
                        u == uid
                            && now.duration_since(t).as_millis() < 450
                            && f32::from(pos.x - p.x).abs() < 8.0
                            && f32::from(pos.y - p.y).abs() < 8.0
                    });
                    this.tab_last_click = Some((now, pos, uid));
                    if is_dbl {
                        this.tab_last_click = None;
                        let slot_now = this.active.min(this.tabs.len().saturating_sub(1));
                        let (sw, sh) = this.stage_size;
                        if this.image_click_hits(slot_now, sw, sh, lx, ly) {
                            this.toggle_slot_fit_actual_at(
                                slot_now,
                                sw,
                                sh,
                                Some((lx, ly)),
                                cx,
                            );
                        }
                        return;
                    }
                    // 拖鸟瞰图时不要同时拖画布；适应窗口模式下整张图已经完整可见，拖动不应退出适应模式
                    if this.mm_drag || this.cur().fit {
                        return;
                    }
                    this.dragging = true;
                    this.drag_start = event.position;
                    this.pan_start = this.cur().pan;
                    this.drag_scroll_start = this.cur().pdf_scroll;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _w, cx| {
                    if this.cur().pdf.is_some() && !this.cur().fit {
                        this.dragging = true;
                        this.drag_start = event.position;
                        this.pan_start = this.cur().pan;
                        this.drag_scroll_start = this.cur().pdf_scroll;
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    this.blur_inputs(cx);
                    this.context_submenu = None;
                    this.context_menu = Some((f32::from(event.position.x), f32::from(event.position.y)));
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _w, cx| {
                    let was_drag = this.dragging;
                    this.dragging = false;
                    let mut changed = was_drag;
                    if this.cur().edit.is_some() {
                        this.edit_crop_mouse_up(cx);
                        changed = true;
                    }
                    if this.pdf_selecting {
                        this.pdf_selecting = false;
                        changed = true;
                    }
                    if this.ocr_selecting {
                        this.ocr_selecting = false;
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _: &gpui::MouseUpEvent, _w, cx| {
                    if this.dragging {
                        this.dragging = false;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &gpui::MouseMoveEvent, _w, cx| {
                let lx = f32::from(event.position.x) - sidebar_w;
                let ly = f32::from(event.position.y) - crate::TITLEBAR_H;
                if this.cur().edit.is_some() {
                    this.edit_crop_mouse_move((lx, ly), cx);
                    return;
                }
                if this.ocr_selecting {
                    let slot = this.active.min(this.tabs.len().saturating_sub(1));
                    let (sw, sh) = this.stage_size;
                    this.ocr_selection_extend(slot, sw, sh, lx, ly, cx);
                    return;
                }
                if this.pdf_selecting {
                    let slot = this.active.min(this.tabs.len().saturating_sub(1));
                    let (sw, sh) = this.stage_size;
                    this.pdf_selection_extend(slot, sw, sh, lx, ly, cx);
                    return;
                }
                if this.dragging && !this.mm_drag {
                    if this.cur().fit {
                        return;
                    }
                    let dx = event.position.x - this.drag_start.x;
                    let dy = event.position.y - this.drag_start.y;
                    let base = this.pan_start;
                    if this.cur().pdf.is_some() {
                        // PDF 连续滚动：与图片 / SVG 一样自由平移，允许把页面拖出窗口
                        let scroll0 = this.drag_scroll_start;
                        let tab = this.cur_mut();
                        tab.pan = point(base.x + dx, px(0.));
                        tab.pdf_scroll = scroll0 - f32::from(dy);
                    } else {
                        let tab = this.cur_mut();
                        tab.pan = point(base.x + dx, base.y + dy);
                    }
                    cx.notify();
                    return;
                }
                if this.cur().pdf.is_some() && this.cur().edit.is_none() && !this.mm_drag {
                    let slot = this.active.min(this.tabs.len().saturating_sub(1));
                    let (sw, sh) = this.stage_size;
                    let over_ocr = this
                        .ocr_overlay_hit_at(slot, sw, sh, lx, ly)
                        .and_then(|(ov, nx, ny)| ocr_char_at_norm(&ov, nx, ny, false))
                        .is_some();
                    let over_text = over_ocr
                        || this
                            .pdf_point_to_page_at(slot, sw, sh, lx, ly)
                            .and_then(|(page, nx, ny)| {
                                this.pdf_char_at(slot, page, nx, ny, false)
                            })
                            .is_some();
                    if over_text != this.pdf_hover_text {
                        this.pdf_hover_text = over_text;
                        cx.notify();
                    }
                }
            }))
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _w, cx| {
                if this.cur().edit.is_some() {
                    return;
                }
                let dy: f32 = match event.delta {
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 60.0,
                    ScrollDelta::Lines(p) => p.y,
                };
                if dy.abs() <= 0.01 {
                    return;
                }
                let ax = f32::from(event.position.x) - sidebar_w;
                let ay = f32::from(event.position.y) - crate::TITLEBAR_H;
                let mod_held = match this.zoom_mod {
                    ZoomMod::Ctrl => event.modifiers.control,
                    ZoomMod::Alt => event.modifiers.alt,
                    ZoomMod::Shift => event.modifiers.shift,
                };
                // PDF 模式：修饰键 + 滚轮缩放；适应视图下滚轮翻页；放大后滚轮连续滚动页面流
                if this.cur().pdf.is_some() {
                    if mod_held {
                        this.wheel_acc = 0.0;
                        let factor = (1.0 + dy * 0.12).clamp(0.5, 2.0);
                        this.zoom_by_at(factor, Some((ax, ay)), cx);
                    } else if this.cur().fit {
                        this.wheel_acc += dy;
                        if this.wheel_acc.abs() >= 1.0 {
                            let delta = if this.wheel_acc > 0.0 { -1 } else { 1 };
                            this.wheel_acc = 0.0;
                            this.nav(delta, cx);
                        }
                    } else {
                        this.wheel_acc = 0.0;
                        let lo = this.pdf_min_scroll;
                        let hi = this.pdf_max_scroll;
                        let tab = this.cur_mut();
                        tab.pdf_scroll = (tab.pdf_scroll - dy * 56.0).clamp(lo, hi);
                        cx.notify();
                    }
                    return;
                }
                // 图片模式：滚轮直接缩放，或修饰键 + 滚轮缩放（此时普通滚轮切换图片）
                if this.wheel_zoom || mod_held {
                    this.wheel_acc = 0.0;
                    // 夹住倍数，避免个别鼠标驱动的异常滚动量把比例一次拉到极限
                    let factor = (1.0 + dy * 0.12).clamp(0.5, 2.0);
                    this.zoom_by_at(factor, Some((ax, ay)), cx);
                } else {
                    this.wheel_acc += dy;
                    if this.wheel_acc.abs() >= 1.0 {
                        // 向上滚（dy > 0）上一页 / 上一张，向下滚下一页 / 下一张
                        let delta = if this.wheel_acc > 0.0 { -1 } else { 1 };
                        this.wheel_acc = 0.0;
                        // 上一张还没加载完就忽略连续滚动，避免同时解码多张超大图把界面拖死
                        if !this.cur().loading {
                            this.nav(delta, cx);
                        }
                    }
                }
            }));

        if let Some((epreview, ew, eh, crop_mode, crop_rect, _dirty)) = edit_snap.as_ref() {
            // 图片编辑预览：锁定适应画布，叠加裁切选区
            let ewf = (*ew as f32).max(1.0);
            let ehf = (*eh as f32).max(1.0);
            let efs = fit_scale(stage_w, stage_h, ewf, ehf);
            let edw = (ewf * efs).max(1.0);
            let edh = (ehf * efs).max(1.0);
            let ix = (stage_w - edw) / 2.0;
            let iy = (stage_h - edh) / 2.0;
            self.edit_view = Some((ix, iy, edw, edh));
            let mut stack = div()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .w(px(stage_w))
                .h(px(stage_h))
                .overflow_hidden();
            stack = stack.child(
                img(epreview.clone())
                    .absolute()
                    .left(px(ix))
                    .top(px(iy))
                    .w(px(edw))
                    .h(px(edh))
                    .object_fit(ObjectFit::Fill),
            );
            if *crop_mode {
                let x0 = ix + (crop_rect[0] / ewf * edw).clamp(0.0, edw);
                let y0 = iy + (crop_rect[1] / ehf * edh).clamp(0.0, edh);
                let x1 = ix + (((crop_rect[0] + crop_rect[2]) / ewf) * edw).clamp(0.0, edw);
                let y1 = iy + (((crop_rect[1] + crop_rect[3]) / ehf) * edh).clamp(0.0, edh);
                let cw = (x1 - x0).max(1.0);
                let ch = (y1 - y0).max(1.0);
                let dim = gpui::rgba(0x00000073);
                if y0 > iy + 0.5 {
                    stack = stack.child(
                        div()
                            .absolute()
                            .left(px(ix))
                            .top(px(iy))
                            .w(px(edw))
                            .h(px((y0 - iy).max(0.0)))
                            .bg(dim),
                    );
                }
                if y1 < iy + edh - 0.5 {
                    stack = stack.child(
                        div()
                            .absolute()
                            .left(px(ix))
                            .top(px(y1))
                            .w(px(edw))
                            .h(px((iy + edh - y1).max(0.0)))
                            .bg(dim),
                    );
                }
                if x0 > ix + 0.5 {
                    stack = stack.child(
                        div()
                            .absolute()
                            .left(px(ix))
                            .top(px(y0))
                            .w(px((x0 - ix).max(0.0)))
                            .h(px(ch))
                            .bg(dim),
                    );
                }
                if x1 < ix + edw - 0.5 {
                    stack = stack.child(
                        div()
                            .absolute()
                            .left(px(x1))
                            .top(px(y0))
                            .w(px((ix + edw - x1).max(0.0)))
                            .h(px(ch))
                            .bg(dim),
                    );
                }
                // 三分构图辅助线
                if cw > 42.0 && ch > 42.0 {
                    let grid = gpui::rgba(0xffffff66);
                    for k in 1..3 {
                        let gx = x0 + cw * k as f32 / 3.0;
                        let gy = y0 + ch * k as f32 / 3.0;
                        stack = stack
                            .child(
                                div()
                                    .absolute()
                                    .left(px(gx))
                                    .top(px(y0))
                                    .w(px(1.0))
                                    .h(px(ch))
                                    .bg(grid),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(px(x0))
                                    .top(px(gy))
                                    .w(px(cw))
                                    .h(px(1.0))
                                    .bg(grid),
                            );
                    }
                }
                stack = stack.child(
                    div()
                        .absolute()
                        .left(px(x0))
                        .top(px(y0))
                        .w(px(cw))
                        .h(px(ch))
                        .border_1()
                        .border_color(pal.accent),
                );
                // 四角拖拽手柄
                for (hx, hy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
                    stack = stack.child(
                        div()
                            .absolute()
                            .left(px(hx - 5.0))
                            .top(px(hy - 5.0))
                            .size(px(10.))
                            .rounded(px(2.))
                            .bg(rgb(0xffffff))
                            .border_1()
                            .border_color(pal.accent),
                    );
                }
            }
            stage = stage.child(stack);
        } else if let (true, Some((boxes, scroll, _max))) = (pdf_cont, pdf_cont_snap.as_ref()) {
            // PDF 连续页面流：按页纵向堆叠，页间露出画布底色作为间隔
            let mut stack = div()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.))
                .overflow_hidden();
            for (i, b) in boxes.iter().enumerate() {
                let top = b.0 - *scroll;
                let (w, h) = (b.1, b.2);
                if top + h < -4.0 || top > stage_h + 4.0 {
                    continue;
                }
                let x = (stage_w - w) / 2.0 + f32::from(pan.x);
                let mut pg = div()
                    .relative()
                    .absolute()
                    .left(px(x))
                    .top(px(top))
                    .w(px(w))
                    .h(px(h))
                    .bg(rgb(0xffffff))
                    .border_1()
                    .border_color(gpui::rgba(0x00000024))
                    .overflow_hidden();
                if let Some(im) = pdf_pages_snap.get(i).and_then(|o| o.clone()) {
                    pg = pg.child(
                        img(gpui::ImageSource::Render(im))
                            .size_full()
                            .object_fit(ObjectFit::Fill),
                    );
                } else {
                    pg = pg.child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(rgb(0x9aa0a6))
                            .child(format!("正在渲染第 {} 页…", i + 1)),
                    );
                }
                // 超高倍缩放：用按当前视口物理像素重新光栅化的局部图覆盖可见区域
                if let Some(crop) = pdf_crop_snap.get(i).and_then(|o| o.as_ref()) {
                    let cur_px_w = ((w * dpr) as f32).round().max(1.0) as u32;
                    let cur_px_h = ((h * dpr) as f32).round().max(1.0) as u32;
                    if crop.full_w == cur_px_w && crop.full_h == cur_px_h {
                        pg = pg.child(
                            div()
                                .absolute()
                                .left(px(crop.left))
                                .top(px(crop.top))
                                .w(px(crop.w.max(1.0)))
                                .h(px(crop.h.max(1.0)))
                                .child(
                                    img(gpui::ImageSource::Render(crop.image.clone()))
                                        .size_full()
                                        .object_fit(ObjectFit::Fill),
                                ),
                        );
                    }
                }
                // 文本选择高亮
                if let Some(rects) = pdf_sel_snaps.get(i) {
                    for r in rects {
                        pg = pg.child(
                            div()
                                .absolute()
                                .left(px(r[0] * w))
                                .top(px(r[1] * h))
                                .w(px(((r[2] - r[0]) * w).max(1.0)))
                                .h(px(((r[3] - r[1]) * h).max(1.0)))
                                .bg(gpui::rgba(0x3b82f666)),
                        );
                    }
                }
                // 搜索结果高亮（当前命中橙色，其余黄色）
                for (hi, hit) in search_hits_snap.iter().enumerate() {
                    if hit.page != i {
                        continue;
                    }
                    let is_cur = hi == search_pos_snap;
                    for r in &hit.rects {
                        pg = pg.child(
                            div()
                                .absolute()
                                .left(px(r[0] * w))
                                .top(px(r[1] * h))
                                .w(px(((r[2] - r[0]) * w).max(1.0)))
                                .h(px(((r[3] - r[1]) * h).max(1.0)))
                                .bg(if is_cur {
                                    gpui::rgba(0xff7a1a88)
                                } else {
                                    gpui::rgba(0xffd23f55)
                                })
                                .border_1()
                                .border_color(if is_cur {
                                    gpui::rgba(0xff6a00ee)
                                } else {
                                    gpui::rgba(0xffb300aa)
                                }),
                        );
                    }
                }
                // OCR 结果覆盖原文（仅覆盖识别过的页）
                if let Some(ov) = ocr_overlay_snap.as_ref() {
                    if ov.page == Some(i) {
                        for d in ocr_overlay_children(ov, w, h) {
                            pg = pg.child(d);
                        }
                        for d in ocr_highlight_children(&ocr_sel_rects_snap, w, h) {
                            pg = pg.child(d);
                        }
                    }
                }
                stack = stack.child(pg);
            }
            stage = stage.child(stack);
        } else if pdf_active && fit {
            // PDF 适应视图：直接用 RenderImage 页面贴图（默认已按屏幕物理像素光栅化），
            // 大窗口下还会补一张更高分辨率的高清页，避免把低清位图拉大。
            if let Some(st) = pdf_doc.as_ref() {
                let page_now = pdf_page.min(st.pages.saturating_sub(1));
                let (dw0, dh0) = st.display_size_for_rot(page_now, rot);
                let (vw0, vh0) = (dw0 as f32, dh0 as f32);
                let fs = fit_scale(stage_w, stage_h, vw0, vh0);
                let disp_w = (vw0 * fs).max(1.0);
                let disp_h = (vh0 * fs).max(1.0);
                let box_left = (stage_w - disp_w) / 2.0 + f32::from(pan.x);
                let box_top = (stage_h - disp_h) / 2.0 + f32::from(pan.y);
                let mut boxed = div()
                    .relative()
                    .absolute()
                    .left(px(box_left))
                    .top(px(box_top))
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .bg(rgb(0xffffff))
                    .border_1()
                    .border_color(gpui::rgba(0x00000024))
                    .overflow_hidden();
                // 1px 边框会让内容区比盒子小 2px，而覆盖层是按内容区起算的：
                // 直接用 disp_w/disp_h 定位，整页文字会沿右下方向漂一两个像素。
                let page_w = (disp_w - 2.0).max(1.0);
                let page_h = (disp_h - 2.0).max(1.0);
                if let Some(im) = pdf_pages_snap.get(pdf_page).cloned().flatten() {
                    boxed = boxed.child(
                        img(gpui::ImageSource::Render(im))
                            .size_full()
                            .object_fit(ObjectFit::Fill),
                    );
                } else {
                    boxed = boxed.child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(rgb(0x9aa0a6))
                            .child(format!("正在渲染第 {} 页…", pdf_page + 1)),
                    );
                }
                if let Some(rects) = pdf_sel_snaps.get(pdf_page) {
                    for r in rects {
                        boxed = boxed.child(
                            div()
                                .absolute()
                                .left(px(r[0] * page_w))
                                .top(px(r[1] * page_h))
                                .w(px(((r[2] - r[0]) * page_w).max(1.0)))
                                .h(px(((r[3] - r[1]) * page_h).max(1.0)))
                                .bg(gpui::rgba(0x3b82f666)),
                        );
                    }
                }
                for (hi, hit) in search_hits_snap.iter().enumerate() {
                    if hit.page != pdf_page {
                        continue;
                    }
                    let is_cur = hi == search_pos_snap;
                    for r in &hit.rects {
                        boxed = boxed.child(
                            div()
                                .absolute()
                                .left(px(r[0] * page_w))
                                .top(px(r[1] * page_h))
                                .w(px(((r[2] - r[0]) * page_w).max(1.0)))
                                .h(px(((r[3] - r[1]) * page_h).max(1.0)))
                                .bg(if is_cur {
                                    gpui::rgba(0xff7a1a88)
                                } else {
                                    gpui::rgba(0xffd23f55)
                                })
                                .border_1()
                                .border_color(if is_cur {
                                    gpui::rgba(0xff6a00ee)
                                } else {
                                    gpui::rgba(0xffb300aa)
                                }),
                        );
                    }
                }
                if let Some(ov) = ocr_overlay_snap.as_ref() {
                    if ov.page == Some(pdf_page) {
                        for d in ocr_overlay_children(ov, page_w, page_h) {
                            boxed = boxed.child(d);
                        }
                        for d in ocr_highlight_children(&ocr_sel_rects_snap, page_w, page_h) {
                            boxed = boxed.child(d);
                        }
                    }
                }
                stage = stage.child(boxed);
            }
        } else if let Some(l) = &loaded_snapshot {
            let im = paint.clone().unwrap_or_else(|| l.4.clone());
            // 自己算图片框，不交给 ObjectFit::Contain：
            // GPUI 的 Contain 只按宽度收，纵向会溢出画布，而且图片框没法自己带圆角。
            let (disp_w, disp_h) = if vw > 0.0 && vh > 0.0 {
                ((vw * scale).max(1.0), (vh * scale).max(1.0))
            } else {
                (stage_w, stage_h)
            };
            let box_left = (stage_w - disp_w) / 2.0 + f32::from(pan.x);
            let box_top = (stage_h - disp_h) / 2.0 + f32::from(pan.y);
            // 大图分块渲染：只为画布可见范围请求/解码一块位图，整图概览打底
            let mut tiled_overlay: Option<TiledBitmap> = None;
            let mut tiled_base: Option<Arc<gpui::RenderImage>> = None;
            if let Some(src) = &tiled_src {
                tiled_base = tiled_overview_snap.clone();
                if let Some(req) = tiled_visible_request(
                    vw, vh, disp_w, disp_h, box_left, box_top, stage_w, stage_h, rot, chan,
                    self.dpr,
                ) {
                    let slot_now = self.active.min(self.tabs.len().saturating_sub(1));
                    self.ensure_tiled_region(slot_now, src.clone(), req, cx);
                    if let Some(b) = self
                        .tabs
                        .get(slot_now)
                        .and_then(|t| t.tiled.as_ref())
                        .and_then(|t| t.bitmap.as_ref())
                    {
                        if b.rot == rot
                            && b.chan == chan
                            && b.lod_milli >= src.overview_lod_milli().saturating_mul(80) / 100
                        {
                            let vx0 = (-box_left).max(0.0);
                            let vx1 = (stage_w - box_left).min(disp_w);
                            let vy0 = (-box_top).max(0.0);
                            let vy1 = (stage_h - box_top).min(disp_h);
                            // 只画与可见区域有交集的位图
                            let bl = b.ox / vw * disp_w;
                            let bt = b.oy / vh * disp_h;
                            let br = (b.ox + b.ow) / vw * disp_w;
                            let bb = (b.oy + b.oh) / vh * disp_h;
                            if br > vx0 && bl < vx1 && bb > vy0 && bt < vy1 {
                                tiled_overlay = Some(b.clone());
                            }
                        }
                    }
                }
            }
            // 矢量图（SVG / EPS / 传统 AI）：放大超过初始位图分辨率后，
            // 按当前视口可见区域重新光栅化到屏幕物理像素，保持矢量清晰。
            let mut vec_crop_snap: Option<VecCropRender> = None;
            let vector_src = self
                .cur()
                .loaded
                .as_ref()
                .and_then(|l| l.vector.clone());
            if !pdf_active
                && rot == 0
                && chan == viewer::Channel::Rgb
                && edit_snap.is_none()
                && vector_src.is_some()
            {
                let src = vector_src.unwrap();
                let dpr = self.dpr.max(1.0);
                let need = disp_w * dpr > src.base_px.0 as f32 * 1.02
                    || disp_h * dpr > src.base_px.1 as f32 * 1.02;
                if need && disp_w > 1.0 && disp_h > 1.0 {
                    let full_w = (disp_w * dpr).round().max(1.0) as u32;
                    let full_h = (disp_h * dpr).round().max(1.0) as u32;
                    let vx0 = box_left.max(0.0);
                    let vx1 = (box_left + disp_w).min(stage_w);
                    let vy0 = box_top.max(0.0);
                    let vy1 = (box_top + disp_h).min(stage_h);
                    if vx1 - vx0 >= 1.0 && vy1 - vy0 >= 1.0 {
                        let fx0 = (((vx0 - box_left) / disp_w) * full_w as f32).floor();
                        let fy0 = (((vy0 - box_top) / disp_h) * full_h as f32).floor();
                        let fx1 = (((vx1 - box_left) / disp_w) * full_w as f32).ceil();
                        let fy1 = (((vy1 - box_top) / disp_h) * full_h as f32).ceil();
                        let x0 = fx0.clamp(0.0, full_w as f32) as u32;
                        let y0 = fy0.clamp(0.0, full_h as f32) as u32;
                        let x1 = fx1.clamp(0.0, full_w as f32) as u32;
                        let y1 = fy1.clamp(0.0, full_h as f32) as u32;
                        if x1 > x0 && y1 > y0 {
                            let key = VecCropKey {
                                tab_uid: self.cur().uid,
                                full_w,
                                full_h,
                                x: x0,
                                y: y0,
                                w: x1 - x0,
                                h: y1 - y0,
                            };
                            self.ensure_vector_crop(slot, key, src, cx);
                        } else {
                            self.clear_vector_crop(slot);
                        }
                    } else {
                        self.clear_vector_crop(slot);
                    }
                } else {
                    self.clear_vector_crop(slot);
                }
                vec_crop_snap = self.cur().vec_crop.clone();
            } else if vector_src.is_some() {
                self.clear_vector_crop(slot);
            }
            let mut boxed = div()
                .relative()
                .absolute()
                .left(px(box_left))
                .top(px(box_top))
                .w(px(disp_w))
                .h(px(disp_h))
                .bg(rgb(0xffffff))
                .when(pdf_active && !edit_active, |d| {
                    d.border_1()
                        .border_color(gpui::rgba(0x00000024))
                })
                .overflow_hidden();
            // 透明像素用棋盘格衬底显示（白底 + 灰色棋盘格）：
            // 不透明图片会完全盖住衬底，透明图片则能清楚区分透明区与白色内容。
            boxed = boxed.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .bg(gpui::checkerboard(rgb(0xd8d8d8), 10.0)),
            );
            if let Some(base) = tiled_base {
                boxed = boxed.child(
                    img(gpui::ImageSource::Render(base))
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                );
                if let Some(b) = tiled_overlay.as_ref() {
                    let bl = b.ox / vw * disp_w;
                    let bt = b.oy / vh * disp_h;
                    let bw = (b.ow / vw * disp_w).max(1.0);
                    let bh = (b.oh / vh * disp_h).max(1.0);
                    boxed = boxed.child(
                        div()
                            .absolute()
                            .left(px(bl))
                            .top(px(bt))
                            .w(px(bw))
                            .h(px(bh))
                            .overflow_hidden()
                            .child(
                                img(gpui::ImageSource::Render(b.image.clone()))
                                    .size_full()
                                    .object_fit(ObjectFit::Fill),
                            ),
                    );
                }
            } else {
                boxed = boxed.child(
                    img(im)
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                );
            }
            // 矢量图局部高清重绘层（仅覆盖需要物理像素的可见区域）
            if let Some(crop) = vec_crop_snap.as_ref() {
                if vw > 0.0 && vh > 0.0 {
                    let sx = disp_w / vw;
                    let sy = disp_h / vh;
                    boxed = boxed.child(
                        div()
                            .absolute()
                            .left(px(crop.left * sx))
                            .top(px(crop.top * sy))
                            .w(px((crop.w * sx).max(1.0)))
                            .h(px((crop.h * sy).max(1.0)))
                            .child(
                                img(crop.image.clone())
                                    .size_full()
                                    .object_fit(ObjectFit::Fill),
                            ),
                    );
                }
            }
            // PDF 当前页的文本选择高亮
            if pdf_active {
                if let Some(rects) = pdf_sel_snaps.get(pdf_page) {
                    for r in rects {
                        boxed = boxed.child(
                            div()
                                .absolute()
                                .left(px(r[0] * disp_w))
                                .top(px(r[1] * disp_h))
                                .w(px(((r[2] - r[0]) * disp_w).max(1.0)))
                                .h(px(((r[3] - r[1]) * disp_h).max(1.0)))
                                .bg(gpui::rgba(0x3b82f666)),
                        );
                    }
                }
            }
            // PDF 当前页的搜索命中高亮
            if pdf_active {
                for (hi, hit) in search_hits_snap.iter().enumerate() {
                    if hit.page != pdf_page {
                        continue;
                    }
                    let is_cur = hi == search_pos_snap;
                    for r in &hit.rects {
                        boxed = boxed.child(
                            div()
                                .absolute()
                                .left(px(r[0] * disp_w))
                                .top(px(r[1] * disp_h))
                                .w(px(((r[2] - r[0]) * disp_w).max(1.0)))
                                .h(px(((r[3] - r[1]) * disp_h).max(1.0)))
                                .bg(if is_cur {
                                    gpui::rgba(0xff7a1a88)
                                } else {
                                    gpui::rgba(0xffd23f55)
                                })
                                .border_1()
                                .border_color(if is_cur {
                                    gpui::rgba(0xff6a00ee)
                                } else {
                                    gpui::rgba(0xffb300aa)
                                }),
                        );
                    }
                }
            }
            if let Some(ov) = ocr_overlay_snap.as_ref() {
                if !pdf_active && ov.page.is_none() {
                    for d in ocr_overlay_children(ov, disp_w, disp_h) {
                        boxed = boxed.child(d);
                    }
                    for d in ocr_highlight_children(&ocr_sel_rects_snap, disp_w, disp_h) {
                        boxed = boxed.child(d);
                    }
                }
            }
            stage = stage.child(boxed);
        } else if loading_snap {
            // 后台正在读盘 / 解码：先给个轻提示，不卡住界面
            stage = stage.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(7.))
                            .rounded(px(10.))
                            .bg(pal.pane)
                            .border_1()
                            .border_color(pal.hairline)
                            .text_size(px(12.))
                            .text_color(pal.ink_muted)
                            .child("正在加载…"),
                    ),
            );
        } else {
            // 没有打开图片：欢迎区 + 当前支持的全部格式列表
            let mut col = div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.));
            if let Some(e) = &error {
                col = col.child(
                    div()
                        .max_w(px(500.))
                        .text_size(px(11.))
                        .text_color(pal.ink)
                        .child(e.clone()),
                );
            }
            col = col
                .child(
                    div()
                        .text_size(px(15.))
                        .text_color(pal.ink)
                        .child("把图片或 PDF 拖到这里"),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(pal.ink_faint)
                        .child("或点击下方按钮打开 · 支持以下格式"),
                )
                .child(
                    c::primary_button(pal, "stage-open", "打开图片 / 文档")
                        .tip("选择要打开的图片或 PDF 文件（Ctrl+O）", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.open_dialog(cx))),
                )
                .child(div().mt(px(8.)).child(supported_formats_card(pal)));
            stage = stage.child(col);
        }
        }

        // ---------- 图片编辑工具条：固定在画布底部正中 ----------
        if let Some((_, ew, eh, crop_mode, crop_rect, dirty)) = edit_snap.as_ref() {
            let mut bar = div()
                .id("edit-toolbar")
                .flex()
                .items_center()
                .gap(px(2.))
                .h(px(40.))
                .px(px(6.))
                .rounded(px(12.))
                .bg(pal.pane)
                .border_1()
                .border_color(pal.border)
                // 点在工具条上时不要让画布收到按下事件（否则会误开始拖裁切框）
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                    }),
                );
            if *crop_mode {
                let cw = crop_rect[2].round().max(1.0) as u32;
                let ch = crop_rect[3].round().max(1.0) as u32;
                bar = bar
                    .child(
                        div()
                            .px(px(6.))
                            .text_size(px(10.5))
                            .text_color(pal.ink_muted)
                            .child(format!("裁切选区 {cw} × {ch} px")),
                    )
                    .child(
                        c::text_btn(pal, "edit-crop-apply", "应用裁切", true)
                            .tip("按当前选区裁剪图片", dark)
                            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                this.edit_apply_crop(cx)
                            })),
                    )
                    .child(
                        c::text_btn(pal, "edit-crop-full", "整张图", false)
                            .tip("把裁切选区重置为整张图片", dark)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _w, cx| this.edit_begin_crop(cx)),
                            ),
                    )
                    .child(
                        c::text_btn(pal, "edit-crop-cancel", "取消", false)
                            .tip("退出裁切选区，不修改图片（Esc）", dark)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _w, cx| this.edit_cancel_crop(cx)),
                            ),
                    );
            } else {
                let ext = self.cur().ext();
                let status = if *dirty {
                    format!("{ew} × {eh} · 已修改")
                } else {
                    format!("{ew} × {eh}")
                };
                bar = bar
                    .child(
                        div()
                            .px(px(6.))
                            .text_size(px(10.5))
                            .text_color(if *dirty { pal.accent } else { pal.ink_muted })
                            .child(status),
                    )
                    .child(
                        c::text_btn(pal, "edit-crop", "裁切", false)
                            .tip("进入裁切模式：在图片上拖动选择保留区域", dark)
                            .on_click(cx.listener(
                                |this, _: &ClickEvent, _w, cx| this.edit_begin_crop(cx),
                            )),
                    )
                    .child(
                        c::text_btn(pal, "edit-rot-l", "左转 90°", false)
                            .tip("逆时针旋转 90°", dark)
                            .on_click(cx.listener(
                                |this, _: &ClickEvent, _w, cx| this.edit_rotate(-90, cx),
                            )),
                    )
                    .child(
                        c::text_btn(pal, "edit-rot-r", "右转 90°", false)
                            .tip("顺时针旋转 90°", dark)
                            .on_click(cx.listener(
                                |this, _: &ClickEvent, _w, cx| this.edit_rotate(90, cx),
                            )),
                    )
                    .child(
                        c::text_btn(pal, "edit-flip-h", "水平翻转", false)
                            .tip("左右镜像翻转", dark)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _w, cx| this.edit_flip(true, cx)),
                            ),
                    )
                    .child(
                        c::text_btn(pal, "edit-flip-v", "垂直翻转", false)
                            .tip("上下镜像翻转", dark)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _w, cx| this.edit_flip(false, cx)),
                            ),
                    )
                    .child(
                        c::text_btn(pal, "edit-reset", "重置", false)
                            .tip("放弃修改，恢复到进入编辑时的图像", dark)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _w, cx| this.edit_reset(cx)),
                            ),
                    )
                    .child(div().w(px(1.)).h(px(16.)).mx(px(4.)).bg(pal.hairline))
                    .child(
                        c::text_btn(pal, "edit-save-as", "另存为…", false)
                            .tip("把编辑结果另存为新文件（PNG / JPEG / WebP 等）", dark)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _w, cx| this.edit_save_as(cx)),
                            ),
                    );
                if viewer::can_overwrite_ext(&ext) {
                    let armed = self.overwrite_armed;
                    bar = bar.child(
                        c::text_btn(
                            pal,
                            "edit-overwrite",
                            if armed { "再点一次确认覆盖" } else { "覆盖保存" },
                            armed,
                        )
                        .tip(
                            if armed {
                                "再次点击确认覆盖原文件"
                            } else {
                                "保存修改并覆盖原文件（需点击两次确认）"
                            },
                            dark,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.edit_overwrite(cx)
                        })),
                    );
                }
            }
            stage = stage.child(
                div()
                    .absolute()
                    .bottom(px(14.))
                    .left(px(0.))
                    .right(px(0.))
                    .flex()
                    .justify_center()
                    .child(bar),
            );
        }

        // ---------- 动图控制条：固定在画布底部正中（不随图片缩放 / 平移）----------
        // 放在 stage 上而不是图片框里，缩放到再大、拖到哪，它都在窗口中下方、底栏正上方
        if let (true, Some(total)) = (anim_capable && !self.split_on, anim_total) {
            // 深色磨砂底 + 白字 / 白图标，浅色主题压在浅色图片上也看得清
            let scrim = gpui::rgba(0x000000a6);
            let dot_off = gpui::rgba(0xffffff66);
            let dot_on = gpui::rgb(0xffffff);
            let mut pill = div()
                .flex()
                .items_center()
                .gap(px(1.))
                .h(px(38.))
                .pl(px(6.))
                .pr(px(10.))
                .rounded(px(19.))
                .bg(scrim)
                .child(
                    anim_ctl(
                        "anim-prev",
                        AnimIcon::Prev,
                        cx.listener(|this, _: &ClickEvent, _w, cx| this.step_anim_frame(-1, cx)),
                    )
                    .tip("上一帧（←）", dark),
                )
                .child(
                    anim_ctl(
                        "anim-play",
                        if anim_paused { AnimIcon::Play } else { AnimIcon::Pause },
                        cx.listener(|this, _: &ClickEvent, _w, cx| this.toggle_anim_play(cx)),
                    )
                    .tip(if anim_paused { "播放动图（空格）" } else { "暂停动图（空格）" }, dark),
                )
                .child(
                    anim_ctl(
                        "anim-next",
                        AnimIcon::Next,
                        cx.listener(|this, _: &ClickEvent, _w, cx| this.step_anim_frame(1, cx)),
                    )
                    .tip("下一帧（→）", dark),
                )
                .child(div().w(px(1.)).h(px(16.)).ml(px(5.)).mr(px(6.)).bg(gpui::rgba(0xffffff3d)));

            if total <= 10 {
                // 帧少就一排圆点，点哪个跳哪帧
                let mut dots = div().flex().items_center().gap(px(2.));
                for i in 0..total {
                    let on = i == anim_frame;
                    dots = dots.child(
                        div()
                            .id(("gif-dot", i))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(16.))
                            .cursor_pointer()
                            .tip(format!("跳到第 {} 帧", i + 1), dark)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                this.set_frame(i, cx)
                            }))
                            .child(
                                div()
                                    .size(px(if on { 7. } else { 5. }))
                                    .rounded(px(4.))
                                    .bg(if on { dot_on } else { dot_off }),
                            ),
                    );
                }
                pill = pill.child(dots);
            } else {
                // 帧多就一条进度轨 + 计数，几百个圆点没法点
                const TRACK: f32 = 76.0;
                let frac = (anim_frame + 1) as f32 / total as f32;
                pill = pill
                    .child(
                        div()
                            .w(px(TRACK))
                            .h(px(3.))
                            .rounded(px(1.5))
                            .bg(dot_off)
                            .child(
                                div()
                                    .w(px((TRACK * frac).clamp(2.0, TRACK)))
                                    .h(px(3.))
                                    .rounded(px(1.5))
                                    .bg(gpui::rgb(0xffffff)),
                            ),
                    )
                    .child(
                        div()
                            .ml(px(7.))
                            .text_size(px(9.5))
                            .text_color(gpui::rgba(0xffffffd9))
                            .child(format!("{} / {}", anim_frame + 1, total)),
                    );
            }

            stage = stage.child(
                div()
                    .absolute()
                    .bottom(px(14.))
                    .left(px(0.))
                    .right(px(0.))
                    .flex()
                    .justify_center()
                    .child(pill),
            );
        }

        // 后台正在算旋转 / 通道：画布顶部中间给个深色磨砂提示，不挡图也不依赖信息卡开着
        if view_busy {
            stage = stage.child(
                div()
                    .absolute()
                    .top(px(10.))
                    .left(px(0.))
                    .right(px(0.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .h(px(22.))
                            .px(px(10.))
                            .rounded(px(11.))
                            .bg(gpui::rgba(0x000000a6))
                            .text_color(gpui::rgb(0xffffff))
                            .text_size(px(10.))
                            .flex()
                            .items_center()
                            .child("正在处理旋转 / 通道…"),
                    ),
            );
        }

        // ---------- 右下角鸟瞰图 ----------
        // 分栏对比时鸟瞰图贴到当前聚焦那一侧的右下角，而不是压到另一侧画布上
        let corner_right = if self.split_on
            && !self.tabs.is_empty()
            && self.split_focus == SplitSide::Left
        {
            8.0 + split_right_w
        } else {
            8.0
        };
        let mut corner = div()
            .absolute()
            .bottom(px(8.))
            .right(px(corner_right))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(8.));

        // ---------- 左下角信息卡 ----------
        let mut leftcol = div()
            .absolute()
            .bottom(px(8.))
            .left(px(8.))
            .flex()
            .flex_col()
            .items_start();

        if let Some(l) = &loaded_snapshot {
            // 只有缩放后图片超出画布（放大到需要平移才能看全）才显示鸟瞰图；
            // 适应窗口 / 小图 / 缩小态能看全整张图，鸟瞰图没有意义，直接隐藏
            let disp_w = vw * scale;
            let disp_h = vh * scale;
            let overflow = vw > 0.0
                && (disp_w > stage_w + 0.5 || disp_h > stage_h + 0.5);
            if overflow && !pdf_cont && !edit_active {
                let vis_w = (stage_w / scale).min(vw);
                let vis_h = (stage_h / scale).min(vh);
                {
                    const MM_W: f32 = 150.0;
                    const MM_H: f32 = 104.0;
                    let mm = (MM_W / vw).min(MM_H / vh);
                    let (mw, mh) = (vw * mm, vh * mm);
                    let cx_img = (vw / 2.0 - f32::from(pan.x) / scale)
                        .clamp(vis_w / 2.0, (vw - vis_w / 2.0).max(vis_w / 2.0));
                    let cy_img = (vh / 2.0 - f32::from(pan.y) / scale)
                        .clamp(vis_h / 2.0, (vh - vis_h / 2.0).max(vis_h / 2.0));
                    // 拖动鸟瞰图：按屏幕位移换算回图片位移，直接把视图挪过去
                    corner = corner.child(
                        div()
                            .id("minimap")
                            .w(px(mw))
                            .h(px(mh))
                            .relative()
                            .rounded(px(6.))
                            .overflow_hidden()
                            .border_1()
                            .border_color(pal.border)
                            .bg(pal.stage)
                            .cursor_grab()
                            .when(self.mm_drag, |d| d.cursor_grabbing())
                            .child(
                                if let Some(ov) = tiled_overview_snap.clone() {
                                    img(gpui::ImageSource::Render(ov))
                                        .size_full()
                                        .rounded(px(6.))
                                        .object_fit(ObjectFit::Fill)
                                        .into_any_element()
                                } else {
                                    img(paint.clone().unwrap_or_else(|| l.4.clone()))
                                        .size_full()
                                        .rounded(px(6.))
                                        .object_fit(ObjectFit::Fill)
                                        .into_any_element()
                                },
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(px((cx_img - vis_w / 2.0) * mm))
                                    .top(px((cy_img - vis_h / 2.0) * mm))
                                    .w(px(vis_w * mm))
                                    .h(px(vis_h * mm))
                                    .rounded(px(2.))
                                    .border_1()
                                    .border_color(pal.accent)
                                    .bg(pal.accent.opacity(0.14)),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &gpui::MouseDownEvent, _w, cx| {
                                    this.mm_drag = true;
                                    this.mm_last = ev.position;
                                    // 从「适应」开始拖时先把比例定下来，否则拖了看不出变化
                                    if this.cur().fit {
                                        let z = this.last_fit_scale;
                                        let t = this.cur_mut();
                                        t.zoom = z;
                                        t.fit = false;
                                    }
                                    cx.notify();
                                }),
                            )
                            .on_mouse_move(cx.listener(
                                move |this, ev: &gpui::MouseMoveEvent, _w, cx| {
                                    if !this.mm_drag {
                                        return;
                                    }
                                    let dx = f32::from(ev.position.x - this.mm_last.x);
                                    let dy = f32::from(ev.position.y - this.mm_last.y);
                                    this.mm_last = ev.position;
                                    let sc = if this.cur().fit {
                                        this.last_fit_scale
                                    } else {
                                        this.cur().zoom
                                    };
                                    let (mx, my) = (dx / mm * sc, dy / mm * sc);
                                    let t = this.cur_mut();
                                    t.pan = point(t.pan.x - px(mx), t.pan.y - px(my));
                                    if this.split_on && this.split_lock && this.tabs.len() > 1 {
                                        let active = this.active;
                                        let other = this.split_other.min(this.tabs.len() - 1);
                                        if other != active {
                                            let ot = &mut this.tabs[other];
                                            ot.pan =
                                                point(ot.pan.x - px(mx), ot.pan.y - px(my));
                                        }
                                    }
                                    cx.notify();
                                },
                            ))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &gpui::MouseUpEvent, _w, cx| {
                                    if this.mm_drag {
                                        this.mm_drag = false;
                                        cx.notify();
                                    }
                                }),
                            ),
                    );
                }
            }
        }

        if self.info_open && !pdf_active && !edit_active && !self.split_on {
            let body = match &loaded_snapshot {
                Some(l) => {
                    let mut col = div().flex().flex_col().pb(px(5.));
                    if let Some(st) = &stats_snap {
                        let total_bits = u32::from(st.bit_depth) * u32::from(st.channels);
                        let dpi = match st.dpi {
                            Some((x, y)) => format!("{x} × {y}"),
                            None => "未标注".to_string(),
                        };
                        col = col
                            .child(c::kv_row(
                                pal,
                                "尺寸",
                                format!(
                                    "{} × {} · {}{}",
                                    l.0,
                                    l.1,
                                    st.ratio,
                                    if st.megapixels >= 0.1 {
                                        format!(" · {:.1} MP", st.megapixels)
                                    } else {
                                        String::new()
                                    }
                                ),
                            ))
                            .child(c::kv_row(
                                pal,
                                "格式",
                                format!("{} · {}", l.2, viewer::human_size(l.3)),
                            ))
                            .child(c::kv_row(
                                pal,
                                "位深",
                                if st.is_raw {
                                    format!("{} 位 · 原始数据", st.bit_depth)
                                } else {
                                    format!("{} 位/通道 · {} 位", st.bit_depth, total_bits)
                                },
                            ))
                            .child(c::kv_row(
                                pal,
                                "色彩",
                                format!(
                                    "{} · {} 通道{}",
                                    st.color,
                                    st.channels,
                                    if st.has_alpha { " · 有透明" } else { "" }
                                ),
                            ))
                            .child(c::kv_row(pal, "DPI", dpi));
                        if let Some(total) = anim_total {
                            let state = if anim_running {
                                "播放中"
                            } else if anim_capable && anim_paused {
                                "已暂停"
                            } else if view_busy {
                                "处理中…"
                            } else {
                                "静态"
                            };
                            let capped = if total >= viewer::MAX_FRAMES {
                                " · 截断"
                            } else {
                                ""
                            };
                            let kind = anim_kind.unwrap_or("");
                            col = col.child(c::kv_row(
                                pal,
                                "动画",
                                format!("{kind} · {total} 帧 · {state}{capped}"),
                            ));
                        }
                        // 格式专属参数：色彩空间 / ICC / 扫描 / 压缩 / EXIF
                        for (k, v) in &st.extra {
                            col = col.child(c::kv_row(pal, k, v.clone()));
                        }
                    } else {
                        col = col
                            .child(c::kv_row(pal, "尺寸", format!("{} × {}", l.0, l.1)))
                            .child(c::kv_row(
                                pal,
                                "格式",
                                format!("{} · {}", l.2, viewer::human_size(l.3)),
                            ));
                    }

                    // ---------- 旋转（矢量图没有像素可转，整段隐藏）----------
                    let has_pixels = stats_snap.is_some();
                    let rot_label = if rot == 0 {
                        "旋转".to_string()
                    } else {
                        format!("旋转 {rot}°")
                    };
                    if has_pixels || pdf_active {
                    col = col.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .py(px(3.5))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(pal.ink_faint)
                                    .child(rot_label),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(2.))
                                    .child(
                                        c::icon_btn(pal, "rot-ccw", "↺")
                                            .tip("逆时针旋转 90°（Shift+R）", dark)
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, _w, cx| this.rotate_by(-90, cx),
                                            )),
                                    )
                                    .child(
                                        c::icon_btn(pal, "rot-cw", "↻")
                                            .tip("顺时针旋转 90°（R）", dark)
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, _w, cx| this.rotate_by(90, cx),
                                            )),
                                    )
                                    .child(
                                        c::text_btn(pal, "rot-180", "180", rot == 180)
                                            .tip("旋转 180°（上下颠倒）", dark)
                                            .on_click(
                                                cx.listener(|this, _: &ClickEvent, _w, cx| {
                                                    this.rotate_by(180, cx)
                                                }),
                                            ),
                                    )
                                    .child(
                                        c::text_btn(pal, "rot-reset", "复位", rot == 0)
                                            .tip("清除旋转，恢复原始方向", dark)
                                            .on_click(
                                                cx.listener(|this, _: &ClickEvent, _w, cx| {
                                                    this.set_rot(0, cx)
                                                }),
                                            ),
                                    ),
                            ),
                    );
                    }

                    // ---------- 色彩通道 ----------
                    let mut seg = div()
                        .flex()
                        .gap(px(2.))
                        .p(px(2.))
                        .rounded(px(7.))
                        .bg(pal.pane_alt);
                    for ch in viewer::Channel::ALL {
                        seg = seg.child(
                            c::text_btn(pal, chan_id(ch), ch.label(), ch == chan)
                                .tip(format!("只查看{}通道", ch.label()), dark)
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _w, cx| {
                                        this.set_channel(ch, cx)
                                    },
                                )),
                        );
                    }
                    if has_pixels {
                    col = col.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .py(px(3.5))
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(pal.ink_faint)
                                    .child("通道"),
                            )
                            .child(seg),
                    );
                    } else {
                        col = col.child(
                            div()
                                .pt(px(6.))
                                .text_size(px(10.))
                                .text_color(pal.ink_faint)
                                .child("矢量图 · 无像素统计"),
                        );
                    }

                    // ---------- 直方图 ----------
                    if let Some(st) = &stats_snap {
                        if st.hist_max == 0 {
                            col = col.child(
                                div()
                                    .pt(px(5.))
                                    .pb(px(2.))
                                    .text_size(px(9.5))
                                    .text_color(pal.ink_faint)
                                    .child("直方图 · 后台计算中…"),
                            );
                        } else {
                            let rows: Vec<(Vec<u32>, gpui::Rgba)> = if st.channels <= 2 {
                                vec![(st.hist_gray.clone(), pal.ink_muted)]
                            } else {
                                vec![
                                    (st.hist[0].clone(), rgb(0xe05454)),
                                    (st.hist[1].clone(), rgb(0x4fb477)),
                                    (st.hist[2].clone(), rgb(0x4c86e8)),
                                ]
                            };
                            col = col
                                .child(
                                    div()
                                        .pt(px(5.))
                                        .pb(px(2.))
                                        .text_size(px(9.5))
                                        .text_color(pal.ink_faint)
                                        .child("直方图"),
                                )
                                .child(hist_element(rows, st.hist_max, pal));
                        }
                    }
                    col
                }
                None => div()
                    .px(px(11.))
                    .py(px(10.))
                    .text_size(px(11.))
                    .text_color(pal.ink_faint)
                    .child("打开图片后显示元数据"),
            };
            leftcol = leftcol.child(
                div()
                    .id("info-card")
                    .w(px(crate::INFO_W))
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .bg(pal.pane)
                    .border_1()
                    .border_color(pal.border)
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(30.))
                            .pl(px(10.))
                            .pr(px(2.))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .text_size(px(10.5))
                            .text_color(pal.ink_muted)
                            .child(div().flex_1().child("图片信息"))
                            .child(
                                c::icon_btn(pal, "info-close", "✕")
                                    .tip("关闭图片信息面板（I）", dark)
                                    .on_click(cx.listener(
                                    |this, _: &ClickEvent, _w, cx| {
                                        this.info_open = false;
                                        this.persist();
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(div().flex().flex_col().px(px(9.)).child(body)),
            );
        }

        stage = stage.child(corner);
        stage = stage.child(leftcol);

        // 顶部提示（打印结果等）
        if let Some(msg) = &self.toast {
            stage = stage.child(
                div()
                    .absolute()
                    .top(px(10.))
                    .left(px(0.))
                    .right(px(0.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .h(px(24.))
                            .px(px(12.))
                            .rounded(px(12.))
                            .bg(gpui::rgba(0x000000b8))
                            .text_color(gpui::rgb(0xffffff))
                            .text_size(px(10.5))
                            .flex()
                            .items_center()
                            .child(msg.clone()),
                    ),
            );
        }

        // 画布不再套白色圆角面板：stage 直接铺满标题栏与底栏之间的全部区域
        let canvas_pane = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .child(stage);

        // ---------- PDF 左侧栏：目录 / 书签 + 文档信息 ----------
        let pdf_sidebar = if show_pdf_sidebar {
            pdf_snap.as_ref().map(|(pages, outline, version, title, page_sizes)| {
                let is_dir = pdf_side_tab == PdfSideTab::Directory;
                let is_bm = pdf_side_tab == PdfSideTab::Bookmarks;
                let is_thumbs = pdf_side_tab == PdfSideTab::Thumbnails;
                let mut sb = div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .w(px(sidebar_w))
                    .min_h(px(0.))
                    .h_full()
                    .bg(pal.pane)
                    .border_r_1()
                    .border_color(pal.hairline);
                // 三个独立标签：目录（文档自带目录）/ 书签（用户收藏页）/ 缩略图（页预览）
                sb = sb.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(3.))
                        .h(px(34.))
                        .px(px(8.))
                        .border_b_1()
                        .border_color(pal.hairline)
                        .child(
                            c::icon_tile(pal, "pdf-side-dir", is_dir)
                                .tip("显示文档自带的目录大纲", dark)
                                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                    this.pdf_side_tab = PdfSideTab::Directory;
                                    cx.notify();
                                }))
                                .child(c::icon_svg(
                                    c::ICO_TOC,
                                    15.0,
                                    if is_dir { pal.accent } else { pal.ink_muted },
                                )),
                        )
                        .child(
                            c::icon_tile(pal, "pdf-side-bm", is_bm)
                                .tip("显示我收藏的页码书签", dark)
                                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                    this.pdf_side_tab = PdfSideTab::Bookmarks;
                                    cx.notify();
                                }))
                                .child(c::icon_svg(
                                    c::ICO_BOOKMARK,
                                    15.0,
                                    if is_bm { pal.accent } else { pal.ink_muted },
                                )),
                        )
                        .child(
                            c::icon_tile(pal, "pdf-side-thumb", is_thumbs)
                                .tip("显示每一页的缩略图预览", dark)
                                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                    this.pdf_side_tab = PdfSideTab::Thumbnails;
                                    cx.notify();
                                }))
                                .child(c::icon_svg(
                                    c::ICO_THUMBS,
                                    15.0,
                                    if is_thumbs { pal.accent } else { pal.ink_muted },
                                )),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(pal.ink_faint)
                                .child(if is_dir {
                                    format!("{} 项", outline.len())
                                } else if is_bm {
                                    format!("{} 个", pdf_bookmarks.len())
                                } else {
                                    format!("{pages} 页")
                                }),
                        ),
                );
                if is_dir {
                    // 目录：只展示 PDF 文档自带的目录（大纲），按层级缩进
                    let mut list = div()
                        .id("pdf-toc")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .py(px(4.));
                    if outline.is_empty() {
                        list = list.child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(4.))
                                .pt(px(34.))
                                .px(px(16.))
                                .text_size(px(10.))
                                .text_color(pal.ink_faint)
                                .child("此文档没有目录")
                                .child("带目录的 PDF 会在这里按层级显示"),
                        );
                    } else {
                        for (i, item) in outline.iter().enumerate() {
                            let active = item.page == Some(pdf_page);
                            let page = item.page.unwrap_or(0);
                            let mut row = div()
                                .id(("pdf-toc", i))
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(5.))
                                .h(px(26.))
                                .pl(px(10. + (item.depth.min(6) as f32) * 11.))
                                .pr(px(8.))
                                .text_size(px(10.5))
                                .text_color(if active { pal.accent } else { pal.ink_muted })
                                .hover(move |s| s.bg(pal.hover).text_color(pal.ink));
                            if active {
                                row = row.bg(pal.active);
                            }
                            if item.page.is_some() {
                                row = row
                                    .cursor_pointer()
                                    .tip(format!("跳转到第 {} 页", page + 1), dark)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                        this.goto_pdf_page(page, cx)
                                    }));
                            }
                            row = row
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(8.))
                                        .text_color(if active { pal.accent } else { pal.ink_faint })
                                        .child("•"),
                                )
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(item.title.clone()),
                                );
                            list = list.child(row);
                        }
                    }
                    sb = sb.child(list);
                } else if is_bm {
                    // 书签：用户自己收藏的页码
                    let marked = pdf_bookmarks.contains(&pdf_page);
                    let mut col = div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.));
                    col = col.child(
                        div()
                            .flex()
                            .flex_none()
                            .p(px(8.))
                            .border_b_1()
                            .border_color(pal.hairline)
                            .child(
                                c::text_btn(
                                    pal,
                                    "pdf-bm-toggle",
                                    if marked { "移除当前页书签" } else { "添加当前页书签" },
                                    marked,
                                )
                                .tip(
                                    if marked {
                                        "从书签中移除当前页"
                                    } else {
                                        "把当前页加入书签，方便以后再打开"
                                    },
                                    dark,
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                    this.toggle_pdf_bookmark(pdf_page, cx)
                                })),
                            ),
                    );
                    let mut list = div()
                        .id("pdf-bookmarks")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .py(px(4.));
                    if pdf_bookmarks.is_empty() {
                        list = list.child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(4.))
                                .pt(px(24.))
                                .px(px(16.))
                                .text_size(px(10.))
                                .text_color(pal.ink_faint)
                                .child("还没有书签")
                                .child("翻到需要记住的页面，点击上方按钮添加"),
                        );
                    } else {
                        for (i, &bp) in pdf_bookmarks.iter().enumerate() {
                            let active = bp == pdf_page;
                            let label = outline
                                .iter()
                                .find(|it| it.page == Some(bp))
                                .map(|it| it.title.clone());
                            let mut row = div()
                                .id(("pdf-bm-item", i))
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(5.))
                                .h(px(34.))
                                .px(px(10.))
                                .text_size(px(10.))
                                .text_color(if active { pal.accent } else { pal.ink_muted })
                                .hover(move |s| s.bg(pal.hover).text_color(pal.ink));
                            if active {
                                row = row.bg(pal.active);
                            }
                            let mut info = div()
                                .id(("pdf-bm-jump", i))
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .cursor_pointer()
                                .tip(format!("跳转到第 {} 页", bp + 1), dark)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                    this.goto_pdf_page(bp, cx)
                                }))
                                .child(format!("第 {} 页", bp + 1));
                            if let Some(t) = label {
                                info = info.child(
                                    div()
                                        .text_size(px(9.))
                                        .text_color(pal.ink_faint)
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(t),
                                );
                            }
                            row = row.child(info).child(
                                div()
                                    .id(("pdf-bm-del", i))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(22.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .text_size(px(10.))
                                    .text_color(pal.ink_faint)
                                    .hover(move |s| s.bg(pal.hover).text_color(pal.ink))
                                    .tip("移除该页书签", dark)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                        this.toggle_pdf_bookmark(bp, cx)
                                    }))
                                    .child("✕"),
                            );
                            list = list.child(row);
                        }
                    }
                    col = col.child(list);
                    sb = sb.child(col);
                } else {
                    // 缩略图：单列纵向预览，点击跳页
                    let mut grid = div()
                        .id("pdf-thumbs")
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.))
                        .p(px(8.))
                        .flex_1()
                        .min_h(px(0.))
                        .track_scroll(&thumbs_scroll)
                        .overflow_y_scroll();
                    for i in 0..*pages {
                        let (pw, ph) = page_sizes.get(i).copied().unwrap_or((595.0, 842.0));
                        let ratio = (ph / pw).clamp(0.4, 2.0);
                        let active = i == pdf_page;
                        let mut frame = div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(190.))
                            .h(px((190.0 * ratio).round()))
                            .rounded(px(3.))
                            .bg(pal.pane_alt)
                            .border_1()
                            .border_color(if active { pal.accent } else { pal.hairline })
                            .overflow_hidden();
                        if let Some(Some(im)) = pdf_thumbs.get(i) {
                            frame = frame.child(img(im.clone()).size_full().object_fit(ObjectFit::Contain));
                        } else {
                            frame = frame.child(
                                div()
                                    .text_size(px(9.))
                                    .text_color(pal.ink_faint)
                                    .child("…"),
                            );
                        }
                        let cell = div()
                            .id(("pdf-thumb", i))
                            .flex()
                            .flex_col()
                            .flex_none()
                            .items_center()
                            .gap(px(3.))
                            .cursor_pointer()
                            .tip(format!("跳转到第 {} 页", i + 1), dark)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                this.goto_pdf_page(i, cx)
                            }))
                            .child(frame)
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(if active { pal.accent } else { pal.ink_muted })
                                    .child(format!("{}", i + 1)),
                            );
                        grid = grid.child(cell);
                    }
                    sb = sb.child(grid);
                }
                // 底部文档信息
                let (pw, ph) = page_sizes.get(pdf_page).copied().unwrap_or((595.0, 842.0));
                let mut foot = div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(px(3.))
                    .px(px(12.))
                    .py(px(9.))
                    .border_t_1()
                    .border_color(pal.hairline);
                if let Some(t) = title {
                    foot = foot.child(
                        div()
                            .text_size(px(10.))
                            .text_color(pal.ink_muted)
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(t.clone()),
                    );
                }
                foot = foot
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(pal.ink_faint)
                            .child(format!("{version} · {pages} 页")),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(pal.ink_faint)
                            .child(format!(
                                "第 {} 页 · {:.0} × {:.0} pt ({:.0} × {:.0} mm)",
                                pdf_page + 1,
                                pw,
                                ph,
                                pw * 25.4 / 72.0,
                                ph * 25.4 / 72.0
                            )),
                    );
                sb = sb.child(foot);
                sb
            })
        } else {
            None
        };
        // ---------- 主体 ----------
        // 横向排布：PDF 模式左边停靠侧栏、右边画布；其他格式只有画布
        let mut body = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .px(px(crate::BODY_PX))
            .pb(px(crate::BODY_PB));
        if let Some(sb) = pdf_sidebar {
            body = body.child(sb);
        }
        body = body.child(canvas_pane);

        // ---------- 底部操作栏 ----------
        let meta_left = if let Some((_, ew, eh, _, _, _)) = edit_snap.as_ref() {
            format!("{ew} × {eh}   编辑中")
        } else {
            match &loaded_snapshot {
                Some(l) => format!(
                    "{} × {}   {}   {}",
                    l.0,
                    l.1,
                    l.2,
                    viewer::human_size(l.3)
                ),
                None => "就绪".to_string(),
            }
        };
        let counter = if let Some((pages, _, _, _, _)) = &pdf_snap {
            format!("{} / {}", pdf_page + 1, pages)
        } else {
            match &loaded_snapshot {
                Some(_) => format!("{} / {}", index + 1, sib_len.max(1)),
                None => String::new(),
            }
        };

        let mut bottombar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(crate::BOTTOMBAR_H))
            .px(px(6.))
            .bg(pal.ground)
            .border_t_1()
            .border_color(pal.hairline);
        if pdf_active {
            // PDF 模式：左下角三个图标开关（目录 / 书签 / 缩略图）
            let pdf_dir_on = self.pdf_sidebar_open && self.pdf_side_tab == PdfSideTab::Directory;
            let pdf_bm_on = self.pdf_sidebar_open && self.pdf_side_tab == PdfSideTab::Bookmarks;
            let pdf_thumb_on =
                self.pdf_sidebar_open && self.pdf_side_tab == PdfSideTab::Thumbnails;
            bottombar = bottombar
                .child(
                    c::icon_tile(pal, "bb-pdf-dir", pdf_dir_on)
                        .tip("打开 / 收起目录侧栏", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            if this.pdf_sidebar_open && this.pdf_side_tab == PdfSideTab::Directory {
                                this.pdf_sidebar_open = false;
                            } else {
                                this.pdf_sidebar_open = true;
                                this.pdf_side_tab = PdfSideTab::Directory;
                            }
                            this.persist();
                            cx.notify();
                        }))
                        .child(c::icon_svg(
                            c::ICO_TOC,
                            15.0,
                            if pdf_dir_on { pal.accent } else { pal.ink_muted },
                        )),
                )
                .child(
                    c::icon_tile(pal, "bb-pdf-bm", pdf_bm_on)
                        .tip("打开 / 收起书签侧栏", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            if this.pdf_sidebar_open && this.pdf_side_tab == PdfSideTab::Bookmarks {
                                this.pdf_sidebar_open = false;
                            } else {
                                this.pdf_sidebar_open = true;
                                this.pdf_side_tab = PdfSideTab::Bookmarks;
                            }
                            this.persist();
                            cx.notify();
                        }))
                        .child(c::icon_svg(
                            c::ICO_BOOKMARK,
                            15.0,
                            if pdf_bm_on { pal.accent } else { pal.ink_muted },
                        )),
                )
                .child(
                    c::icon_tile(pal, "bb-pdf-thumb", pdf_thumb_on)
                        .tip("打开 / 收起缩略图侧栏", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            if this.pdf_sidebar_open
                                && this.pdf_side_tab == PdfSideTab::Thumbnails
                            {
                                this.pdf_sidebar_open = false;
                            } else {
                                this.pdf_sidebar_open = true;
                                this.pdf_side_tab = PdfSideTab::Thumbnails;
                            }
                            this.persist();
                            cx.notify();
                        }))
                        .child(c::icon_svg(
                            c::ICO_THUMBS,
                            15.0,
                            if pdf_thumb_on { pal.accent } else { pal.ink_muted },
                        )),
                );
        } else {
            bottombar = bottombar
                .child(
                    c::icon_btn(pal, "bb-info", "ⓘ")
                        .when(self.info_open, |d| d.bg(pal.active).text_color(pal.ink))
                        .tip("显示 / 隐藏图片信息（I）", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.info_open = !this.info_open;
                            this.persist();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(pal.ink_muted)
                        .child(meta_left),
                );
        }
        bottombar = bottombar.child(div().flex_1());
        if pdf_active {
            // PDF 页码可点击：输入目标页码后回车跳转
            let total_pages = pdf_snap.as_ref().map(|x| x.0).unwrap_or(0);
            let editing = self.page_input.is_some();
            let shown = if editing {
                format!("{}|", self.page_input.clone().unwrap_or_default())
            } else {
                (pdf_page + 1).to_string()
            };
            let page_box = div()
                .id("bb-page-num")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .h(px(26.))
                .min_w(px(58.))
                .px(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(if editing {
                    pal.accent
                } else {
                    pal.border.opacity(0.0)
                })
                .cursor_pointer()
                .hover(move |s| s.bg(pal.hover))
                .tip("点击输入页码并回车跳转（Esc 取消）", dark)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &gpui::MouseDownEvent, _w, cx| cx.stop_propagation()),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                    if this.page_input.is_none() {
                        this.begin_page_input(cx);
                    }
                }))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(if editing { pal.ink } else { pal.ink_faint })
                        .child(shown),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(pal.ink_faint)
                        .child(format!("/ {total_pages}")),
                );
            bottombar = bottombar.child(page_box);
        } else {
            bottombar = bottombar.child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(pal.ink_faint)
                    .child(counter),
            );
        }
        if pdf_active {
            // PDF 模式：右下角原“切换文件”位置替换为上一页 / 下一页
            bottombar = bottombar
                .child(
                    c::icon_btn(pal, "bb-prev", "‹")
                        .tip("上一页（PageUp / ←）", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.step_pdf_page(-1, cx))),
                )
                .child(
                    c::icon_btn(pal, "bb-next", "›")
                        .tip("下一页（PageDown / →）", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.step_pdf_page(1, cx))),
                );
        } else {
            bottombar = bottombar
                .child(
                    c::icon_btn(pal, "bb-prev", "‹")
                        .tip("上一张图片（←）", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.step(-1, cx))),
                )
                .child(
                    c::icon_btn(pal, "bb-next", "›")
                        .tip("下一张图片（→）", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.step(1, cx))),
                );
        }
        if pdf_active {
            bottombar = bottombar
                .child(
                    c::icon_btn(pal, "bb-rot-ccw", "↺")
                        .tip("逆时针旋转视图 90°（Shift+R）", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.rotate_by(-90, cx)
                        })),
                )
                .child(
                    c::icon_btn(pal, "bb-rot-cw", "↻")
                        .tip("顺时针旋转视图 90°（R）", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.rotate_by(90, cx)
                        })),
                );
            if rot != 0 {
                bottombar = bottombar.child(
                    c::text_btn(pal, "bb-rot-reset", "0°", true)
                        .tip("点击恢复 0° 方向", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.rotate_pdf_view(this.active.min(this.tabs.len() - 1), 0, cx)
                        })),
                );
            }
        }
        bottombar = bottombar
            .child(div().w(px(2.)))
            .child(
                c::icon_btn(pal, "bb-zoom-out", "−")
                    .tip("缩小（-）", dark)
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.zoom_by(0.8, cx))),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(42.))
                    .flex()
                    .justify_center()
                    .text_size(px(10.5))
                    .text_color(pal.ink_muted)
                    .child(pct.clone()),
            )
            .child(
                c::icon_btn(pal, "bb-zoom-in", "+")
                    .tip("放大（+ / =）", dark)
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.zoom_by(1.25, cx))),
            )
            .child(
                c::text_btn(pal, "bb-100", "1:1", !fit && (zoom - 1.0).abs() < 0.001)
                    .tip(
                        if pdf_active {
                            "实际大小 1:1：按标准 96 DPI 显示 PDF 页面（1）"
                        } else {
                            "实际大小 1:1，一个图片像素对应一个屏幕像素（1）"
                        },
                        dark,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.actual_size(cx))),
            )
            .child(
                c::text_btn(pal, "bb-fit", "适应", fit)
                    .tip("适应窗口：完整显示整张图片 / 当前页（F）", dark)
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.reset_fit(cx))),
            )
            .child(div().w(px(4.)))
            .child(
                c::icon_tile(pal, "bb-split", self.split_on)
                    .tip("并排分栏对比两份文件；拖动中间分割线可调整宽度", dark)
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.toggle_split(cx)))
                    .child(c::icon_svg(
                        c::ICO_SPLIT,
                        15.0,
                        if self.split_on { pal.accent } else { pal.ink_muted },
                    )),
            );

        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(pal.ground)
            .text_color(pal.ink)
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseDownEvent, _w, cx| {
                    this.blur_inputs(cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _w, cx| {
                let key = event.keystroke.key.as_str();
                // Ctrl+Tab / Ctrl+Shift+Tab 切换标签页（页面输入框 / 搜索框聚焦时也生效）
                if event.keystroke.modifiers.control && key == "tab" {
                    cx.stop_propagation();
                    let dir = if event.keystroke.modifiers.shift { -1 } else { 1 };
                    this.cycle_tab(dir, cx);
                    return;
                }
                // 顶部搜索框输入
                if this.search_focused {
                    match key {
                        "enter" => {
                            cx.stop_propagation();
                            this.execute_search(event.keystroke.modifiers.shift, cx);
                            return;
                        }
                        "escape" => {
                            cx.stop_propagation();
                            this.search_focused = false;
                            cx.notify();
                            return;
                        }
                        "backspace" => {
                            cx.stop_propagation();
                            this.search_query.pop();
                            this.search_dirty = true;
                            this.search_hits.clear();
                            this.search_kind = SearchKind::None;
                            this.search_pos = 0;
                            this.search_busy = false;
                            this.search_run_query.clear();
                            this.search_gen = this.search_gen.wrapping_add(1);
                            cx.notify();
                            return;
                        }
                        "delete" => {
                            cx.stop_propagation();
                            this.search_query.clear();
                            this.search_dirty = true;
                            this.search_hits.clear();
                            this.search_kind = SearchKind::None;
                            this.search_pos = 0;
                            this.search_busy = false;
                            this.search_run_query.clear();
                            this.search_gen = this.search_gen.wrapping_add(1);
                            cx.notify();
                            return;
                        }
                        _ => {}
                    }
                    // 这些键被全局快捷键绑定，交给对应 action 在搜索聚焦时追加字符，避免丢字
                    if matches!(key, "f" | "i" | "t" | "r" | "1" | "=" | "+" | "-")
                        || event.keystroke.modifiers.control
                        || event.keystroke.modifiers.alt
                    {
                        return;
                    }
                    let ch = event
                        .keystroke
                        .key_char
                        .as_deref()
                        .and_then(|s| s.chars().next())
                        .or_else(|| {
                            let mut it = key.chars();
                            match (it.next(), it.next()) {
                                (Some(c), None) => Some(c),
                                _ => None,
                            }
                        })
                        .or_else(|| if key == "space" { Some(' ') } else { None });
                    if let Some(ch) = ch {
                        if this.search_append_char(ch) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }
                    return;
                }
                if !this.search_focused && this.page_input.is_none() {
                    if event.keystroke.modifiers.control && key == "c" {
                        cx.stop_propagation();
                        this.copy_pdf_selection(cx);
                        return;
                    }
                    if event.keystroke.modifiers.control && key == "a"
                        && (this.cur().pdf.is_some() || this.ocr_overlay_on)
                    {
                        cx.stop_propagation();
                        this.select_all_pdf_text(cx);
                        return;
                    }
                }
                if this.page_input.is_none() {
                    return;
                }
                match key {
                    "enter" => {
                        cx.stop_propagation();
                        this.commit_page_input(cx);
                    }
                    "escape" => {
                        cx.stop_propagation();
                        this.page_input = None;
                        cx.notify();
                    }
                    "backspace" => {
                        cx.stop_propagation();
                        if let Some(s) = this.page_input.as_mut() {
                            s.pop();
                        }
                        cx.notify();
                    }
                    "delete" => {
                        cx.stop_propagation();
                        if let Some(s) = this.page_input.as_mut() {
                            s.clear();
                        }
                        cx.notify();
                    }
                    _ => {
                        let single_digit = |text: &str| {
                            let mut it = text.chars();
                            match (it.next(), it.next()) {
                                (Some(c), None) if c.is_ascii_digit() => Some(c),
                                _ => None,
                            }
                        };
                        let digit = event
                            .keystroke
                            .key_char
                            .as_deref()
                            .and_then(single_digit)
                            .or_else(|| single_digit(key));
                        if let Some(ch) = digit {
                            cx.stop_propagation();
                            if let Some(s) = this.page_input.as_mut() {
                                if s.len() < 5 {
                                    s.push(ch);
                                }
                            }
                            cx.notify();
                        }
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &OpenFile, _w, cx| {
                if this.page_input.is_none() && !this.search_focused {
                    this.open_dialog(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PrevImage, _w, cx| {
                if this.page_input.is_none() && !this.search_focused {
                    this.nav(-1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextImage, _w, cx| {
                if this.page_input.is_none() && !this.search_focused {
                    this.nav(1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _w, cx| {
                if this.search_focused {
                    if this.search_append_char('=') {
                        cx.notify();
                    }
                    return;
                }
                if this.page_input.is_none() {
                    this.zoom_by(1.25, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _w, cx| {
                if this.search_focused {
                    if this.search_append_char('-') {
                        cx.notify();
                    }
                    return;
                }
                if this.page_input.is_none() {
                    this.zoom_by(0.8, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FitToWindow, _w, cx| {
                if this.search_focused {
                    if this.search_append_char('f') {
                        cx.notify();
                    }
                    return;
                }
                if this.page_input.is_none() {
                    this.reset_fit(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ActualSize, _w, cx| {
                if this.search_focused {
                    if this.search_append_char('1') {
                        cx.notify();
                    }
                    return;
                }
                if this.page_input.is_some() {
                    // 数字键 1 被全局快捷键「实际大小」占用：编辑页码时把它当输入字符
                    if let Some(s) = this.page_input.as_mut() {
                        if s.len() < 5 {
                            s.push('1');
                        }
                    }
                    cx.notify();
                    return;
                }
                this.actual_size(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleInfo, _w, cx| {
                if this.search_focused {
                    if this.search_append_char('i') {
                        cx.notify();
                    }
                    return;
                }
                if this.page_input.is_some() {
                    return;
                }
                this.info_open = !this.info_open;
                this.persist();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, _w, cx| {
                if this.search_focused {
                    if this.search_append_char('t') {
                        cx.notify();
                    }
                    return;
                }
                if this.page_input.is_some() {
                    return;
                }
                this.mode = this.mode.toggled();
                this.persist();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &RotateCw, _w, cx| {
                if this.search_focused {
                    if this.search_append_char('r') {
                        cx.notify();
                    }
                    return;
                }
                if this.page_input.is_none() {
                    this.rotate_by(90, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RotateCcw, _w, cx| {
                if this.search_focused {
                    if this.search_append_char('R') {
                        cx.notify();
                    }
                    return;
                }
                if this.page_input.is_none() {
                    this.rotate_by(-90, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PrevPage, _w, cx| {
                if this.page_input.is_none() && !this.search_focused {
                    this.nav(-1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextPage, _w, cx| {
                if this.page_input.is_none() && !this.search_focused {
                    this.nav(1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PrintCurrent, window, cx| {
                if this.page_input.is_none() && !this.search_focused {
                    this.print_current(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OcrCurrent, _w, cx| {
                if this.page_input.is_none() && !this.search_focused {
                    this.start_ocr_current(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSettings, _w, cx| {
                if this.page_input.is_some() || this.search_focused {
                    return;
                }
                this.settings_open = !this.settings_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CloseOverlay, _w, cx| {
                if this.context_menu.is_some() {
                    this.context_menu = None;
                    cx.notify();
                } else if this.search_focused {
                    this.search_focused = false;
                    cx.notify();
                } else if this.page_input.is_some() {
                    this.page_input = None;
                    cx.notify();
                } else if this.settings_open {
                    this.settings_open = false;
                    cx.notify();
                } else if this.cur().edit.is_some() {
                    if this.cur().edit.as_ref().map(|e| e.crop_mode) == Some(true) {
                        this.edit_cancel_crop(cx);
                    } else {
                        this.exit_edit(cx);
                    }
                }
            }))
            // 系统拖放：整个窗口都接收图片
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, _w, cx| {
                let imgs: Vec<PathBuf> = paths
                    .paths()
                    .iter()
                    .filter(|p| viewer::is_image(p))
                    .cloned()
                    .collect();
                if let Some(first) = imgs.first() {
                    let first = first.clone();
                    this.open_external(first, cx);
                    // 标签模式下一次拖入多张：其余的都铺成标签
                    if this.open_mode == OpenMode::Tabs {
                        for p in imgs.into_iter().skip(1) {
                            let fit = this.default_fit;
                            this.tabs.push(Tab::empty(fit));
                            let slot = this.tabs.len() - 1;
                            this.active = slot;
                            this.load_into(slot, p, cx);
                        }
                    }
                }
            }))
            // 标题栏延迟拖窗：按下后移动超过阈值才真正开始拖动，这样第二次点击能组成双击
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                // 手动跟随鼠标移动窗口（gpui 0.3 的 start_window_move 在 Windows 上是空实现）
                if let (Some(origin), Some(c0)) = (this.tb_drag_origin, this.tb_drag_cursor0) {
                    if let Some((cx, cy)) = crate::cursor_pos() {
                        crate::move_window_to(
                            window,
                            origin.0 + (cx - c0.0),
                            origin.1 + (cy - c0.1),
                        );
                    }
                    return;
                }
                let Some(start) = this.tb_press else { return };
                let dx = f32::from((event.position.x - start.x).abs());
                let dy = f32::from((event.position.y - start.y).abs());
                // 突然出现的超大位移多半是排队里的陈旧事件，丢掉，别把窗口拽走
                if dx > 600.0 || dy > 600.0 {
                    this.tb_press = None;
                    return;
                }
                if dx > 3.0 || dy > 3.0 {
                    this.tb_press = None;
                    if let (Some(origin), Some(c)) = (crate::window_origin(window), crate::cursor_pos()) {
                        this.tb_drag_origin = Some(origin);
                        this.tb_drag_cursor0 = Some(c);
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _w, _cx| {
                    this.tb_press = None;
                    this.tb_drag_origin = None;
                    this.tb_drag_cursor0 = None;
                    // 指针移出鸟瞰图再松手也要结束拖动
                    this.mm_drag = false;
                }),
            )
            .child(titlebar);
        root = root.child(body).child(bottombar);

        // ---------- 设置中心 ----------
        if self.settings_open {
            let theme_seg = div()
                .flex()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(7.))
                .bg(pal.pane_alt)
                .child(
                    c::text_btn(pal, "set-dark", "深色", self.mode == Mode::Dark)
                        .tip("切换到深色主题（T 可快速切换）", dark)
                        .on_click(
                        cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.mode = Mode::Dark;
                            this.persist();
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    c::text_btn(pal, "set-light", "浅色", self.mode == Mode::Light)
                        .tip("切换到浅色主题（T 可快速切换）", dark)
                        .on_click(
                        cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.mode = Mode::Light;
                            this.persist();
                            cx.notify();
                        }),
                    ),
                );

            let open_seg = div()
                .flex()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(7.))
                .bg(pal.pane_alt)
                .child(
                    c::text_btn(pal, "set-open-fit", "适应窗口", self.default_fit)
                        .tip("打开新图片时自动适应窗口大小", dark)
                        .on_click(
                        cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.default_fit = true;
                            this.persist();
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    c::text_btn(pal, "set-open-100", "实际大小", !self.default_fit)
                        .tip("打开新图片时按 1:1 实际像素显示", dark)
                        .on_click(
                        cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.default_fit = false;
                            this.persist();
                            cx.notify();
                        }),
                    ),
                );

            let multi_seg = div()
                .flex()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(7.))
                .bg(pal.pane_alt)
                .child(
                    c::text_btn(pal, "set-multi-tabs", "标签栏", self.open_mode == OpenMode::Tabs)
                        .tip("多张图片合并到一个窗口，用顶部标签栏切换", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.open_mode = OpenMode::Tabs;
                            this.persist();
                            cx.notify();
                        })),
                )
                .child(
                    c::text_btn(
                        pal,
                        "set-multi-win",
                        "独立窗口",
                        self.open_mode == OpenMode::Windows,
                    )
                    .tip("每张图片单独打开一个窗口，可并排对比", dark)
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                        this.open_mode = OpenMode::Windows;
                        this.persist();
                        cx.notify();
                    })),
                );

            let wheel_seg = div()
                .flex()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(7.))
                .bg(pal.pane_alt)
                .child(
                    c::text_btn(pal, "set-wheel-direct", "直接缩放", self.wheel_zoom)
                        .tip("普通滚轮直接缩放；此时翻页请用 ← / → 或 PageUp / PageDown", dark)
                        .on_click(
                        cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.wheel_zoom = true;
                            this.wheel_acc = 0.0;
                            this.persist();
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    c::text_btn(pal, "set-wheel-mod", "修饰键+滚轮", !self.wheel_zoom)
                        .tip("普通滚轮翻页 / 切换图片；按住组合键 + 滚轮缩放", dark)
                        .on_click(
                        cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.wheel_zoom = false;
                            this.wheel_acc = 0.0;
                            this.persist();
                            cx.notify();
                        }),
                    ),
                );

            let mod_seg = div()
                .flex()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(7.))
                .bg(pal.pane_alt)
                .child(
                    c::text_btn(pal, "set-mod-ctrl", "Ctrl", self.zoom_mod == ZoomMod::Ctrl)
                        .tip("用 Ctrl + 滚轮缩放", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.zoom_mod = ZoomMod::Ctrl;
                            this.persist();
                            cx.notify();
                        })),
                )
                .child(
                    c::text_btn(pal, "set-mod-alt", "Alt", self.zoom_mod == ZoomMod::Alt)
                        .tip("用 Alt + 滚轮缩放", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.zoom_mod = ZoomMod::Alt;
                            this.persist();
                            cx.notify();
                        })),
                )
                .child(
                    c::text_btn(pal, "set-mod-shift", "Shift", self.zoom_mod == ZoomMod::Shift)
                        .tip("用 Shift + 滚轮缩放", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.zoom_mod = ZoomMod::Shift;
                            this.persist();
                            cx.notify();
                        })),
                );

            // ---------- 软件更新 ----------
            let check_locked = matches!(
                self.update_state,
                UpdateUi::Checking
                    | UpdateUi::Downloading { .. }
                    | UpdateUi::Ready { .. }
                    | UpdateUi::Installing
            );
            let check_label: &'static str = if matches!(self.update_state, UpdateUi::Checking) {
                "检查中…"
            } else {
                "检查更新"
            };
            let update_head = div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(pal.ink_muted)
                                .child("软件更新"),
                        )
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(pal.ink_faint)
                                .child(format!("当前版本 v{}", crate::update::APP_VERSION)),
                        ),
                )
                .child(
                    c::text_btn(pal, "set-check-update", check_label, false)
                        .when(check_locked, |d| d.opacity(0.45))
                        .tip("从 GitHub Releases 检查新版本", dark)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                            if check_locked {
                                return;
                            }
                            this.start_check_update(true, cx);
                        })),
                );

            let update_snapshot = self.update_state.clone();
            let mut update_body = div().flex().flex_col().gap(px(6.));
            match update_snapshot {
                UpdateUi::Idle => {
                    update_body = update_body.child(
                        div()
                            .text_size(px(10.))
                            .text_color(pal.ink_faint)
                            .child("点击「检查更新」获取 GitHub 上的最新版本"),
                    );
                }
                UpdateUi::Checking => {
                    update_body = update_body.child(
                        div()
                            .text_size(px(10.))
                            .text_color(pal.ink_muted)
                            .child("正在检查更新…"),
                    );
                }
                UpdateUi::UpToDate => {
                    update_body = update_body.child(
                        div()
                            .text_size(px(10.))
                            .text_color(pal.ink_muted)
                            .child(format!(
                                "已是最新版本 v{}",
                                crate::update::APP_VERSION
                            )),
                    );
                }
                UpdateUi::Available(info) => {
                    let heading = if info.pub_date.is_empty() {
                        format!("发现新版本 v{}", info.version)
                    } else {
                        format!("发现新版本 v{} · {}", info.version, info.pub_date)
                    };
                    let notes = if info.notes.trim().is_empty() {
                        div()
                            .text_size(px(10.))
                            .text_color(pal.ink_muted)
                            .child("包含功能改进与问题修复")
                    } else {
                        div()
                            .text_size(px(10.))
                            .text_color(pal.ink_muted)
                            .line_clamp(3)
                            .child(info.notes.clone())
                    };
                    let info_dl = info.clone();
                    let info_page = info.clone();
                    update_body = update_body
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(pal.accent)
                                .child(heading),
                        )
                        .child(notes)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    c::text_btn(pal, "set-download-update", "下载并安装", true)
                                        .tip("下载安装包并通过 SHA-256 校验", dark)
                                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                            this.start_download_update(info_dl.clone(), cx);
                                        })),
                                )
                                .child(
                                    c::text_btn(pal, "set-release-page", "发布页", false)
                                        .tip("在浏览器中打开 GitHub Release 页面", dark)
                                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                            this.open_update_page(&info_page.page, cx);
                                        })),
                                ),
                        );
                }
                UpdateUi::Downloading {
                    info,
                    downloaded,
                    total,
                } => {
                    let pct = if total > 0 {
                        ((downloaded as f64 / total as f64) * 100.0)
                            .clamp(0.0, 100.0)
                            .round() as u32
                    } else {
                        0
                    };
                    let frac = if total > 0 {
                        (downloaded as f32 / total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let prog_text = if total > 0 {
                        format!(
                            "{}% · {} / {}",
                            pct,
                            fmt_update_bytes(downloaded),
                            fmt_update_bytes(total)
                        )
                    } else {
                        format!("已下载 {}", fmt_update_bytes(downloaded))
                    };
                    let bar_w = ((crate::SETTINGS_W - 24.0) * frac).max(0.0);
                    update_body = update_body
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(pal.accent)
                                .child(format!("正在下载 v{}…", info.version)),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(pal.pane_alt)
                                .overflow_hidden()
                                .child(div().h(px(4.)).w(px(bar_w)).bg(pal.accent)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(9.5))
                                        .text_color(pal.ink_faint)
                                        .child(prog_text),
                                )
                                .child(
                                    c::text_btn(pal, "set-cancel-update", "取消", false)
                                        .tip("取消本次下载", dark)
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, _w, cx| {
                                                this.cancel_download_update(cx);
                                            },
                                        )),
                                ),
                        );
                }
                UpdateUi::Ready { info, path } => {
                    let path_install = path.clone();
                    let info_page = info.clone();
                    update_body = update_body
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(pal.accent)
                                .child(format!(
                                    "v{} 已下载并通过 SHA-256 校验",
                                    info.version
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    c::text_btn(pal, "set-install-update", "重启并安装", true)
                                        .tip("退出 Velo 并静默安装新版本，安装完成后自动启动", dark)
                                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                            this.install_downloaded_update(path_install.clone(), cx);
                                        })),
                                )
                                .child(
                                    c::text_btn(pal, "set-release-page-2", "发布页", false)
                                        .tip("在浏览器中打开 GitHub Release 页面", dark)
                                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                            this.open_update_page(&info_page.page, cx);
                                        })),
                                ),
                        );
                }
                UpdateUi::Installing => {
                    update_body = update_body.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(pal.ink_muted)
                            .child("正在启动安装程序，Velo 将自动退出并重启…"),
                    );
                }
                UpdateUi::Failed { msg, info } => {
                    update_body = update_body.child(
                        div()
                            .text_size(px(10.))
                            .text_color(pal.danger)
                            .line_clamp(3)
                            .child(msg),
                    );
                    if let Some(info) = info {
                        let info_retry = info.clone();
                        let info_page = info.clone();
                        update_body = update_body.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    c::text_btn(pal, "set-retry-download", "重试下载", true)
                                        .tip("重新下载并校验安装包", dark)
                                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                            this.start_download_update(info_retry.clone(), cx);
                                        })),
                                )
                                .child(
                                    c::text_btn(pal, "set-release-page-3", "发布页", false)
                                        .tip("在浏览器中打开 GitHub Release 页面", dark)
                                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                            this.open_update_page(&info_page.page, cx);
                                        })),
                                ),
                        );
                    } else {
                        update_body = update_body.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    c::text_btn(pal, "set-recheck-update", "重新检查", true)
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, _w, cx| {
                                                this.start_check_update(true, cx);
                                            },
                                        )),
                                )
                                .child(
                                    c::text_btn(pal, "set-release-page-4", "发布页", false)
                                        .tip("在浏览器中打开 GitHub Releases 页面", dark)
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, _w, cx| {
                                                this.open_update_page("", cx);
                                            },
                                        )),
                                ),
                        );
                    }
                }
            }
            let auto_row = div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(1.))
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(pal.ink_faint)
                        .child("启动时自动检查更新"),
                )
                .child(
                    c::toggle(pal, "set-auto-update", self.auto_update)
                        .tip("启动约 2 秒后在后台检查 GitHub Releases；发现新版本会在设置按钮上显示红点", dark)
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            this.auto_update = !this.auto_update;
                            this.persist();
                            cx.notify();
                        })),
                );
            let update_block = div()
                .px(px(12.))
                .py(px(10.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .border_b_1()
                .border_color(pal.hairline)
                .child(update_head)
                .child(update_body)
                .child(auto_row);

            // ---------- OCR 模型插件 ----------
            let ocr_ready = self.ocr_active.is_some();
            let ocr_head = div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(pal.ink_muted)
                                .child("OCR 模型插件"),
                        )
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(pal.ink_faint)
                                .child("模型不随软件分发，按需下载安装"),
                        ),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .text_color(if ocr_ready { pal.accent } else { pal.ink_faint })
                        .child(if ocr_ready { "已就绪" } else { "未安装" }),
                );

            let model_state = self.ocr_model_state.clone();
            let active_ocr = self.ocr_active.clone();
            let mut ocr_body = div().flex().flex_col().gap(px(6.));
            for pack in crate::ocr::MODELS {
                let (dl_id, use_id, del_id, cancel_id, retry_id) = ocr_model_btn_ids(pack.id);
                let pack_id = pack.id;
                let downloading = matches!(&model_state, OcrModelState::Downloading { id, .. } if *id == pack_id);
                let failed = match &model_state {
                    OcrModelState::Failed { id, name, msg } if *id == pack_id => {
                        Some((*name, msg.clone()))
                    }
                    _ => None,
                };
                let installed = crate::ocr::is_installed(pack_id);
                let is_active = active_ocr.as_deref() == Some(pack_id);

                let mut row = div()
                    .rounded(px(8.))
                    .bg(pal.pane_alt)
                    .px(px(9.))
                    .py(px(7.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(pal.ink)
                                    .child(pack.name),
                            )
                            .child(
                                div()
                                    .text_size(px(9.))
                                    .text_color(pal.ink_faint)
                                    .child(pack.size_label),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(pal.ink_muted)
                            .child(pack.desc),
                    );

                if downloading {
                    let (downloaded, total) = match &model_state {
                        OcrModelState::Downloading {
                            downloaded, total, ..
                        } => (*downloaded, *total),
                        _ => (0, 0),
                    };
                    let pct = if total > 0 {
                        ((downloaded as f64 / total as f64) * 100.0)
                            .clamp(0.0, 100.0)
                            .round() as u32
                    } else {
                        0
                    };
                    let frac = if total > 0 {
                        (downloaded as f32 / total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let bar_w = ((crate::SETTINGS_W - 24.0 - 18.0) * frac).max(0.0);
                    let prog_text = if total > 0 {
                        format!(
                            "下载中 {}% · {} / {}",
                            pct,
                            fmt_update_bytes(downloaded),
                            fmt_update_bytes(total)
                        )
                    } else {
                        format!("下载中 {}", fmt_update_bytes(downloaded))
                    };
                    row = row
                        .child(
                            div()
                                .w_full()
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(pal.hairline)
                                .overflow_hidden()
                                .child(div().h(px(4.)).w(px(bar_w)).bg(pal.accent)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(9.))
                                        .text_color(pal.ink_faint)
                                        .child(prog_text),
                                )
                                .child(
                                    c::text_btn(pal, cancel_id, "取消", false)
                                        .tip("取消下载模型插件", dark)
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, _w, cx| {
                                                this.cancel_ocr_model_download(cx);
                                            },
                                        )),
                                ),
                        );
                } else if let Some((_, msg)) = failed {
                    row = row
                        .child(
                            div()
                                .text_size(px(9.))
                                .text_color(pal.danger)
                                .line_clamp(3)
                                .child(msg),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    c::text_btn(pal, retry_id, "重试下载", true)
                                        .tip("重新下载并校验模型包", dark)
                                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                            this.start_ocr_model_download(pack_id, cx);
                                        })),
                                ),
                        );
                } else if installed {
                    let action = if is_active {
                        div()
                            .text_size(px(9.5))
                            .text_color(pal.accent)
                            .child("● 使用中")
                            .into_any_element()
                    } else {
                        div()
                            .child(
                                c::text_btn(pal, use_id, "启用", false)
                                    .tip("切换使用该 OCR 模型", dark)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                        this.select_ocr_model(pack_id, cx);
                                    })),
                            )
                            .into_any_element()
                    };
                    row = row.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(action)
                            .child(
                                c::text_btn(pal, del_id, "删除", false)
                                    .tip("删除已下载的模型文件，释放磁盘空间", dark)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                        this.remove_ocr_model(pack_id, cx);
                                    })),
                            ),
                    );
                } else {
                    row = row.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(9.))
                                    .text_color(pal.ink_faint)
                                    .child("尚未安装"),
                            )
                            .child(
                                c::text_btn(pal, dl_id, "下载安装", true)
                                    .tip("下载并校验 OCR 模型插件，安装后可离线使用", dark)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                        this.start_ocr_model_download(pack_id, cx);
                                    })),
                            ),
                    );
                }
                ocr_body = ocr_body.child(row);
            }
            let ocr_block = div()
                .px(px(12.))
                .py(px(10.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .border_b_1()
                .border_color(pal.hairline)
                .child(ocr_head)
                .child(ocr_body);

            let max_card_h = (f32::from(vp.height) - crate::TITLEBAR_H - 16.0).max(200.0);
            let card = div()
                .id("settings-card")
                .occlude()
                .absolute()
                .top(px(crate::TITLEBAR_H + 4.))
                .right(px(10.))
                .w(px(crate::SETTINGS_W))
                .max_h(px(max_card_h))
                .flex()
                .flex_col()
                .rounded(px(10.))
                .bg(pal.pane)
                .border_1()
                .border_color(pal.border)
                .overflow_hidden()
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(32.))
                        .pl(px(12.))
                        .pr(px(4.))
                        .border_b_1()
                        .border_color(pal.hairline)
                        .text_size(px(11.5))
                        .text_color(pal.ink)
                        .child(div().flex_1().child("设置中心"))
                        .child(
                            c::icon_btn(pal, "set-close", "✕")
                                .tip("关闭设置中心（Esc）", dark)
                                .on_click(cx.listener(
                                |this, _: &ClickEvent, _w, cx| {
                                    this.settings_open = false;
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .child(setting_row(pal, "外观", theme_seg))
                .child(setting_row(pal, "打开时", open_seg))
                .child(setting_row(pal, "多图打开", multi_seg))
                .child(setting_row(
                    pal,
                    "图片信息",
                    c::toggle(pal, "set-info", self.info_open)
                        .tip("默认显示 / 隐藏左下角的图片信息面板", dark)
                        .on_click(cx.listener(
                        |this, _: &ClickEvent, _w, cx| {
                            this.info_open = !this.info_open;
                            this.persist();
                            cx.notify();
                        },
                    )),
                ))
                .child(setting_row(pal, "滚轮缩放", wheel_seg));
            // 选了“修饰键+滚轮”才展开组合键选择
            let card = if !self.wheel_zoom {
                card.child(setting_row(pal, "组合键", mod_seg))
            } else {
                card
            };
            let card = card.child(ocr_block).child(update_block).child(
                div()
                    .px(px(12.))
                    .py(px(9.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .text_size(px(10.))
                    .text_color(pal.ink_faint)
                    .child("翻页：← / → 或 PageUp / PageDown（图片与 PDF 通用）")
                    .child("缩放：= / + / -，或按上方滚轮设置")
                    .child("PDF：适应视图滚轮翻页，放大后滚轮连续滚动；组合键 + 滚轮缩放")
                    .child("其他：F 适应 · 1 实际 · I 信息 · T 明暗 · Ctrl+, 设置 · Ctrl+P 打印 · Ctrl+Shift+O OCR"),
            );

            root = root.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full()
                    .child(card),
            );
        }

        // ---------- 右键菜单（图片 / PDF / 编辑 / 空状态各有对应项）----------
        if let Some((mx, my)) = self.context_menu {
            let items = self.context_menu_items();
            let vp_w = f32::from(vp.width);
            let vp_h = f32::from(vp.height);
            let menu_w = 204.0;
            let sub_w = 178.0;
            let item_h = 27.0;
            let sep_h = 7.0;
            let pad = 6.0;
            let entry_h = |e: &CtxEntry| match e {
                CtxEntry::Separator => sep_h,
                _ => item_h,
            };
            let content_h: f32 = items.iter().map(entry_h).sum::<f32>() + pad * 2.0;
            let x = mx.min(vp_w - menu_w - 8.0).max(8.0);
            let y = my.min(vp_h - content_h - 8.0).max(8.0);
            let sub_open = self.context_submenu.and_then(|i| match items.get(i) {
                Some(CtxEntry::Submenu(_, sub)) => Some((i, sub.clone())),
                _ => None,
            });
            let open_idx = sub_open.as_ref().map(|(i, _)| *i);
            let mut menu = div()
                .id("ctx-menu")
                .occlude()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(menu_w))
                .flex()
                .flex_col()
                .py(px(pad))
                .rounded(px(9.))
                .bg(pal.pane)
                .border_1()
                .border_color(pal.border)
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &gpui::MouseDownEvent, _w, cx| cx.stop_propagation()),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|_, _: &gpui::MouseDownEvent, _w, cx| cx.stop_propagation()),
                );
            for (idx, entry) in items.iter().enumerate() {
                match entry {
                    CtxEntry::Separator => {
                        menu = menu.child(
                            div()
                                .flex_none()
                                .h(px(sep_h))
                                .mx(px(8.))
                                .flex()
                                .items_center()
                                .child(div().w_full().h(px(1.)).bg(pal.hairline)),
                        );
                    }
                    CtxEntry::Action(label, action) => {
                        let action = *action;
                        let label = label.clone();
                        let is_danger = matches!(action, CtxAction::EditOverwrite);
                        menu = menu.child(
                            div()
                                .id(("ctx-item", idx))
                                .flex()
                                .flex_none()
                                .items_center()
                                .h(px(item_h))
                                .mx(px(4.))
                                .px(px(9.))
                                .rounded(px(6.))
                                .text_size(px(11.))
                                .text_color(if is_danger { pal.accent } else { pal.ink })
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover))
                                .on_mouse_move(cx.listener(
                                    move |this, _: &gpui::MouseMoveEvent, _w, cx| {
                                        if this.context_submenu.is_some() {
                                            this.context_submenu = None;
                                            cx.notify();
                                        }
                                    },
                                ))
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.run_ctx_action(action, window, cx);
                                }))
                                .child(label),
                        );
                    }
                    CtxEntry::Submenu(label, _) => {
                        let label = label.clone();
                        let open = open_idx == Some(idx);
                        menu = menu.child(
                            div()
                                .id(("ctx-submenu-trigger", idx))
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(4.))
                                .h(px(item_h))
                                .mx(px(4.))
                                .px(px(9.))
                                .rounded(px(6.))
                                .text_size(px(11.))
                                .text_color(pal.ink)
                                .cursor_pointer()
                                .when(open, move |s| s.bg(pal.hover))
                                .hover(move |s| s.bg(pal.hover))
                                .on_mouse_move(cx.listener(
                                    move |this, _: &gpui::MouseMoveEvent, _w, cx| {
                                        if this.context_submenu != Some(idx) {
                                            this.context_submenu = Some(idx);
                                            cx.notify();
                                        }
                                    },
                                ))
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _w, cx| {
                                        this.context_submenu = Some(idx);
                                        cx.notify();
                                    },
                                ))
                                .child(div().flex_1().min_w(px(0.)).child(label))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(pal.ink_faint)
                                        .child("›"),
                                ),
                        );
                    }
                }
            }
            let mut overlay = div()
                .id("ctx-backdrop")
                .occlude()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        this.context_submenu = None;
                        this.blur_inputs(cx);
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        this.context_submenu = None;
                        cx.notify();
                    }),
                )
                .child(menu);
            if let Some((idx, sub_items)) = sub_open {
                let raw_sub_h: f32 = sub_items.iter().map(entry_h).sum::<f32>() + pad * 2.0;
                // 语种条目较多，超出窗口高度时限制高度并在子菜单内滚动
                let sub_h = raw_sub_h.min(vp_h - 16.0);
                let scrollable = raw_sub_h > sub_h + 0.5;
                let top_off: f32 = items[..idx].iter().map(entry_h).sum::<f32>() + pad;
                let sx = if x + menu_w + sub_w + 10.0 <= vp_w {
                    x + menu_w - 4.0
                } else {
                    (x - sub_w + 4.0).max(8.0)
                };
                let sy = (y + top_off).min(vp_h - sub_h - 8.0).max(8.0);
                let mut sp = div()
                    .id("ctx-submenu")
                    .occlude()
                    .absolute()
                    .left(px(sx))
                    .top(px(sy))
                    .w(px(sub_w))
                    .flex()
                    .flex_col()
                    .py(px(pad))
                    .rounded(px(9.))
                    .bg(pal.pane)
                    .border_1()
                    .border_color(pal.border);
                sp = if scrollable {
                    sp.max_h(px(sub_h)).overflow_y_scroll()
                } else {
                    sp.overflow_hidden()
                };
                sp = sp
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &gpui::MouseDownEvent, _w, cx| {
                            cx.stop_propagation()
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|_, _: &gpui::MouseDownEvent, _w, cx| {
                            cx.stop_propagation()
                        }),
                    );
                for (si, ent) in sub_items.into_iter().enumerate() {
                    match ent {
                        CtxEntry::Separator => {
                            sp = sp.child(
                                div()
                                    .flex_none()
                                    .h(px(sep_h))
                                    .mx(px(8.))
                                    .flex()
                                    .items_center()
                                    .child(div().w_full().h(px(1.)).bg(pal.hairline)),
                            );
                        }
                        CtxEntry::Action(label, action) => {
                            sp = sp.child(
                                div()
                                    .id(("ctx-sub-item", si))
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .h(px(item_h))
                                    .mx(px(4.))
                                    .px(px(9.))
                                    .rounded(px(6.))
                                    .text_size(px(11.))
                                    .text_color(pal.ink)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover))
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.run_ctx_action(action, window, cx);
                                        },
                                    ))
                                    .child(label),
                            );
                        }
                        CtxEntry::Submenu(_, _) => {}
                    }
                }
                overlay = overlay.child(sp);
            }
            root = root.child(overlay);
        }

        root
    }
}

/// 空状态卡片里的一个小格式标签
fn fmt_chip(pal: Palette, label: &'static str) -> Div {
    div()
        .px(px(6.5))
        .py(px(1.5))
        .rounded(px(5.))
        .bg(pal.pane_alt)
        .border_1()
        .border_color(pal.hairline)
        .text_size(px(9.))
        .text_color(pal.ink_muted)
        .child(label)
}

/// 没有打开图片时展示的支持格式列表（新增格式时记得同步这里和 viewer::EXTS）
fn supported_formats_card(pal: Palette) -> Div {
    const GROUPS: &[(&str, &[&str])] = &[
        (
            "常规图片",
            &[
                "PNG", "APNG", "JPEG", "WebP", "GIF", "BMP", "ICO", "TIFF", "TGA", "PNM", "QOI",
                "DDS", "HDR", "EXR", "Farbfeld",
            ],
        ),
        ("新一代格式", &["HEIC", "HEIF", "AVIF", "JPEG XL"]),
        ("矢量图",
            &["SVG", "SVGZ", "EPS", "AI (PDF 兼容 / PostScript)", "EMF"],
        ),
        (
            "相机 RAW",
            &[
                "DNG", "CR2", "CR3", "CRW", "NEF", "NRW", "ARW", "SR2", "SRF", "RAF", "RW2",
                "ORF", "PEF", "SRW", "3FR", "FFF", "IIQ", "MOS", "MRW", "X3F", "KDC", "DCR",
                "ERF", "MEF",
            ],
        ),
        ("文档", &["PDF"]),
        ("工程文件", &["PSD", "PSB"]),
    ];

    let mut rows = div().flex().flex_col().gap(px(6.));
    for (title, items) in GROUPS {
        let mut chips = div().flex().flex_wrap().items_center().gap(px(4.));
        for it in *items {
            chips = chips.child(fmt_chip(pal, it));
        }
        rows = rows.child(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .w(px(54.))
                        .pt(px(2.5))
                        .text_size(px(9.))
                        .text_color(pal.ink_faint)
                        .child(*title),
                )
                .child(div().flex_1().min_w(px(0.)).child(chips)),
        );
    }

    div()
        .w(px(500.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .rounded(px(12.))
        .bg(pal.pane)
        .border_1()
        .border_color(pal.border)
        .px(px(14.))
        .py(px(11.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(10.))
                .text_color(pal.ink_muted)
                .child("支持的格式"),
        )
        .child(rows)
}












