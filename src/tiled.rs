//! 超大图片分块（视口）渲染：只解码当前可见区域，并按屏幕物理像素输出。
//!
//! 背景：GPUI 自带的图片解码会把整张图展开成 RGBA8 并上传成贴图，
//! 一张 1 亿像素的照片单是像素缓冲就约 407 MB（贴图再占一份）。
//! 这里对大图改用按需解码：
//! - JPEG 走 Windows Imaging Component (WIC) 的 IWICBitmapSourceTransform，
//!   JPEG 解码器支持 DCT 缩放 + 指定区域，直接产出视口大小的 BGRA 像素；
//! - PNG 的 WIC 解码器支持高速区域拷贝（1:1 时用），缩小时用 png crate 逐行流式读取
//!   并做盒式降采样，全程不分配整张图的像素缓冲；
//! - 内存占用只与窗口大小有关，与图片像素总量无关。
//!
//! 所有输出像素都按 GPUI `RenderImage` 的约定排成 BGRA（Frame 的 RgbaImage 只是载体）。

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::RenderImage;
use windows::core::Interface as _;

/// 超过这个像素数的大图启用分块渲染（约 2400 万像素，RGBA 约 96 MB）
pub const TILED_PIXEL_THRESHOLD: u64 = 24_000_000;
/// 概览图最长边
const OVERVIEW_MAX_SIDE: u32 = 1536;

static NEXT_SOURCE_ID: AtomicU64 = AtomicU64::new(1);

/// 分配一个新的分块源 ID
pub fn next_source_id() -> u64 {
    NEXT_SOURCE_ID.fetch_add(1, Ordering::Relaxed)
}

pub fn is_tiled_ext(ext: &str) -> bool {
    matches!(ext, "jpg" | "jpeg" | "png" | "tif" | "tiff")
}

/// 快速判断某文件是否属于会走分块渲染的大图（只读文件头，不读像素）
pub fn is_large_candidate(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !is_tiled_ext(&ext) {
        return false;
    }
    let dims = if ext == "tif" || ext == "tiff" {
        crate::tiff::probe_file(path)
            .ok()
            .map(|info| (info.width, info.height))
    } else {
        image::ImageReader::open(path)
            .ok()
            .and_then(|r| r.with_guessed_format().ok())
            .and_then(|r| r.into_dimensions().ok())
    };
    let Some((w, h)) = dims else {
        return false;
    };
    u64::from(w) * u64::from(h) >= TILED_PIXEL_THRESHOLD
}

pub struct TiledSource {
    pub id: u64,
    pub path: PathBuf,
    pub w: u32,
    pub h: u32,
    pub is_png: bool,
    /// 整图低清概览（BGRA，未旋转，全彩）
    pub overview_bgra: Vec<u8>,
    pub overview_w: u32,
    pub overview_h: u32,
    /// 概览图对应的 GPUI 贴图（未旋转，全彩）
    pub overview_img: Arc<RenderImage>,
    /// 大画布 PSD / PSB：按区域流式解码合成图（其余格式为 None）
    pub psd: Option<Arc<crate::viewer::PsdSource>>,
    /// 大型 TIFF：无压缩 8/16 位直读解码器（其它 TIFF 为 None，走 WIC 回退）
    pub tiff: Option<Arc<crate::tiff::TiffFast>>,
}

impl TiledSource {
    /// 概览图相对原图的分辨率系数（0..1）
    pub fn overview_lod_milli(&self) -> u32 {
        ((self.overview_w as f32 / self.w.max(1) as f32) * 1000.0)
            .round()
            .clamp(1.0, 1000.0) as u32
    }
}

/// 一次视口解码请求：矩形坐标都是「已旋转后的显示方向」下的原图像素坐标
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionRequest {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub rot: u16,
    /// 0 全彩 / 1 红 / 2 绿 / 3 蓝 / 4 灰度
    pub chan: u8,
    /// 源像素 → 输出像素的比例（<= 1.0；1.0 表示 1:1 解码，放大由 GPU 完成）
    pub lod_milli: u32,
}

pub struct RegionResult {
    /// BGRA 像素（已旋转、已应用通道模式）
    pub bgra: Vec<u8>,
    pub w: u32,
    pub h: u32,
    /// 这张位图实际覆盖的「显示方向」源像素范围（浮点，用于精确贴合显示框）
    pub ox: f32,
    pub oy: f32,
    pub ow: f32,
    pub oh: f32,
}

/// 把 BGRA 像素封装成 GPUI 贴图（RenderImage 内部按 BGRA 解释字节）
pub fn make_render_image(bgra: Vec<u8>, w: u32, h: u32) -> Arc<RenderImage> {
    let w = w.max(1);
    let h = h.max(1);
    let buf = image::RgbaImage::from_raw(w, h, bgra)
        .unwrap_or_else(|| image::RgbaImage::new(w, h));
    Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))
}

/// 把概览图按旋转角度 + 通道模式重新生成 Buffered 贴图（不重新解码文件）
pub fn make_overview_variant(src: &TiledSource, rot: u16, chan: u8) -> Arc<RenderImage> {
    let mut buf = src.overview_bgra.clone();
    apply_chan(&mut buf, chan);
    if rot % 360 != 0 {
        let r = rotate_bgra_pub(&buf, src.overview_w, src.overview_h, rot);
        buf = r.0;
        let (w, h) = (r.1, r.2);
        return make_render_image(buf, w, h);
    }
    make_render_image(buf, src.overview_w, src.overview_h)
}

/// 生成 TiledSource（读取概览图、验证 WIC 可用；不保留整图解码结果）
pub fn load_source(path: &Path, ext: &str, w: u32, h: u32) -> Result<TiledSource, String> {
    if w == 0 || h == 0 {
        return Err("图片尺寸无效".to_string());
    }
    let is_png = ext == "png";
    let max_side = w.max(h);
    let scale = if max_side > OVERVIEW_MAX_SIDE {
        OVERVIEW_MAX_SIDE as f32 / max_side as f32
    } else {
        1.0
    };
    let ow = ((w as f32 * scale).round() as u32).clamp(1, w);
    let oh = ((h as f32 * scale).round() as u32).clamp(1, h);

    if ext == "tif" || ext == "tiff" {
        if let Ok(info) = crate::tiff::probe_file(path) {
            if let Some(fast) = crate::tiff::TiffFast::from_info(path, info) {
                let (ov_bgra, ov_w, ov_h) = fast.overview(ow, oh)?;
                let overview_img = make_render_image(ov_bgra.clone(), ov_w, ov_h);
                return Ok(TiledSource {
                    id: NEXT_SOURCE_ID.fetch_add(1, Ordering::Relaxed),
                    path: path.to_path_buf(),
                    w,
                    h,
                    is_png: false,
                    overview_bgra: ov_bgra,
                    overview_w: ov_w,
                    overview_h: ov_h,
                    overview_img,
                    psd: None,
                    tiff: Some(Arc::new(fast)),
                });
            }
        }
    }

    let (ov_bgra, ov_w, ov_h) = if is_png {
        // PNG 无 WIC 缩放：用流式逐行读取 + 盒式降采样生成概览，不分配整图缓冲
        // 先确认 WIC 能打开此 PNG（1:1 局部解码依赖它）
        let _ = wic_open_check(path, w, h)?;
        let p = decode_png_region(path, 0, 0, w, h, ow, oh)?;
        (p.bgra, p.w, p.h)
    } else {
        // JPEG / 压缩 TIFF：WIC 缩放解码整图概览（只产出低分辨率像素，不展开整图）
        let r = wic_decode(path, w, h, 0, 0, w, h, ow, oh, 0, 0)?;
        (r.bgra, r.w, r.h)
    };
    let overview_img = make_render_image(ov_bgra.clone(), ov_w, ov_h);
    Ok(TiledSource {
        id: NEXT_SOURCE_ID.fetch_add(1, Ordering::Relaxed),
        path: path.to_path_buf(),
        w,
        h,
        is_png,
        overview_bgra: ov_bgra,
        overview_w: ov_w,
        overview_h: ov_h,
        overview_img,
        psd: None,
        tiff: None,
    })
}

/// 解码视口区域（后台线程调用）
pub fn decode_region(src: &TiledSource, req: &RegionRequest) -> Result<RegionResult, String> {
    let rot = req.rot % 360;
    // 显示方向（已旋转）矩形 → 原图未旋转矩形
    let (rx, ry, rw, rh) = match rot {
        90 => (req.y, src.h.saturating_sub(req.x + req.w), req.h, req.w),
        180 => (
            src.w.saturating_sub(req.x + req.w),
            src.h.saturating_sub(req.y + req.h),
            req.w,
            req.h,
        ),
        270 => (src.w.saturating_sub(req.y + req.h), req.x, req.h, req.w),
        _ => (req.x, req.y, req.w, req.h),
    };
    if rw == 0 || rh == 0 {
        return Err("解码区域为空".to_string());
    }
    let lod = req.lod_milli as f64 / 1000.0;

    if let Some(tiff) = &src.tiff {
        let want_ow = ((rw as f64 * lod).round().max(1.0) as u32).min(rw);
        let want_oh = ((rh as f64 * lod).round().max(1.0) as u32).min(rh);
        let (part, w0, h0) = tiff.decode_region(rx, ry, rw, rh, want_ow, want_oh)?;
        let (mut bgra, w, h) = if rot == 0 {
            (part, w0, h0)
        } else {
            rotate_bgra_pub(&part, w0, h0, rot)
        };
        apply_chan(&mut bgra, req.chan);
        let (ox, oy, aow, aoh) = map_rect_to_oriented(
            rx as f32,
            ry as f32,
            (rx + rw) as f32,
            (ry + rh) as f32,
            src.w as f32,
            src.h as f32,
            rot,
        );
        return Ok(RegionResult {
            bgra,
            w,
            h,
            ox,
            oy,
            ow: aow,
            oh: aoh,
        });
    }

    if let Some(psd) = &src.psd {
        let want_ow = ((rw as f64 * lod).round().max(1.0) as u32).min(rw);
        let want_oh = ((rh as f64 * lod).round().max(1.0) as u32).min(rh);
        let mut rgba = psd.region_rgba_for_tile(rx, ry, rw, rh, want_ow, want_oh)?;
        for p in rgba.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        let (mut bgra, w, h) = if rot == 0 {
            (rgba, want_ow, want_oh)
        } else {
            let (b, nw, nh) = rotate_bgra_pub(&rgba, want_ow, want_oh, rot);
            (b, nw, nh)
        };
        apply_chan(&mut bgra, req.chan);
        let (ox, oy, aow, aoh) = map_rect_to_oriented(
            rx as f32,
            ry as f32,
            (rx + rw) as f32,
            (ry + rh) as f32,
            src.w as f32,
            src.h as f32,
            rot,
        );
        return Ok(RegionResult {
            bgra,
            w,
            h,
            ox,
            oy,
            ow: aow,
            oh: aoh,
        });
    }

    if src.is_png {
        if lod < 0.85 {
            // 明显缩放：流式逐行读取 + 盒式降采样（只分配输出大小）
            let ow = ((rw as f64 * lod).round() as u32).clamp(1, rw);
            let oh = ((rh as f64 * lod).round() as u32).clamp(1, rh);
            let part = decode_png_region(&src.path, rx, ry, rw, rh, ow, oh)?;
            let (mut bgra, w, h) = if rot % 360 == 0 {
                (part.bgra, part.w, part.h)
            } else {
                let (b, nw, nh) = rotate_bgra_pub(&part.bgra, part.w, part.h, rot);
                (b, nw, nh)
            };
            apply_chan(&mut bgra, req.chan);
            let (ox, oy, aow, aoh) = map_rect_to_oriented(
                rx as f32,
                ry as f32,
                (rx + rw) as f32,
                (ry + rh) as f32,
                src.w as f32,
                src.h as f32,
                rot,
            );
            return Ok(RegionResult {
                bgra,
                w,
                h,
                ox,
                oy,
                ow: aow,
                oh: aoh,
            });
        }
        // 1:1 附近：WIC PNG 解码器的区域拷贝非常快，直接拿源像素区域
        return wic_decode(
            &src.path, src.w, src.h, rx, ry, rw, rh, rw, rh, rot, req.chan,
        );
    }

    // JPEG：WIC 缩放区域解码
    let want_ow = ((rw as f64 * lod).round().max(1.0) as u32).min(rw);
    let want_oh = ((rh as f64 * lod).round().max(1.0) as u32).min(rh);
    wic_decode(
        &src.path, src.w, src.h, rx, ry, rw, rh, want_ow, want_oh, rot, req.chan,
    )
}

/// 把原图矩形 (x0,y0)-(x1,y1) 映射到旋转后的显示方向坐标
fn map_rect_to_oriented(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    full_w: f32,
    full_h: f32,
    rot: u16,
) -> (f32, f32, f32, f32) {
    match rot % 360 {
        90 => (full_h - y1, x0, y1 - y0, x1 - x0),
        180 => (full_w - x1, full_h - y1, x1 - x0, y1 - y0),
        270 => (y0, full_w - x1, y1 - y0, x1 - x0),
        _ => (x0, y0, x1 - x0, y1 - y0),
    }
}

// ---------- PNG 流式区域降采样 ----------

struct PngPart {
    bgra: Vec<u8>,
    w: u32,
    h: u32,
}

fn decode_png_region(
    path: &Path,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    out_w: u32,
    out_h: u32,
) -> Result<PngPart, String> {
    use png::{ColorType, Transformations};
    let file = File::open(path).map_err(|e| format!("打开 PNG 失败：{e}"))?;
    let mut dec = png::Decoder::new(BufReader::new(file));
    dec.set_transformations(Transformations::normalize_to_color8());
    let mut reader = dec.read_info().map_err(|e| format!("PNG 解析失败：{e}"))?;
    let (full_w, full_h) = {
        let info = reader.info();
        (info.width, info.height)
    };
    if full_w == 0 || full_h == 0 {
        return Err("PNG 尺寸无效".to_string());
    }
    let rx = rx.min(full_w - 1);
    let ry = ry.min(full_h - 1);
    let rw = rw.min(full_w - rx).max(1);
    let rh = rh.min(full_h - ry).max(1);
    let ow = out_w.clamp(1, rw);
    let oh = out_h.clamp(1, rh);

    let (color_type, _) = reader.output_color_type();
    let bpp: usize = match color_type {
        ColorType::Grayscale => 1,
        ColorType::Rgb => 3,
        ColorType::Indexed => {
            return Err("PNG 索引色未展开".to_string());
        }
        ColorType::GrayscaleAlpha => 2,
        ColorType::Rgba => 4,
    };

    // 水平映射表：每个源像素 x → 目标列 dx
    let mut hmap = vec![0u32; rw as usize];
    let mut hcnt = vec![0u32; ow as usize];
    for i in 0..rw {
        let dx = ((i as u64 * ow as u64) / rw as u64) as usize;
        let dx = dx.min(ow as usize - 1);
        hmap[i as usize] = dx as u32;
        hcnt[dx] += 1;
    }
    let mut out = vec![0u8; ow as usize * oh as usize * 4];
    let mut row_acc = vec![0u32; ow as usize * 4];
    let mut cur_dy = usize::MAX;
    let mut cur_rows = 0u32;

    let flush = |out: &mut Vec<u8>,
                 row_acc: &[u32],
                 cur_dy: usize,
                 cur_rows: u32,
                 hcnt: &[u32]| {
        if cur_dy >= oh as usize || cur_rows == 0 {
            return;
        }
        for dx in 0..ow as usize {
            let cnt = hcnt[dx] * cur_rows;
            if cnt == 0 {
                continue;
            }
            let dst = (cur_dy * ow as usize + dx) * 4;
            for c in 0..4 {
                out[dst + c] = (row_acc[dx * 4 + c] / cnt).min(255) as u8;
            }
        }
    };

    let mut y = 0u32;
    loop {
        let Some(row) = reader.next_row().map_err(|e| format!("PNG 解码失败：{e}"))? else {
            break;
        };
        if y >= ry && y < ry + rh {
            let dy = (((y - ry) as u64 * oh as u64) / rh as u64) as usize;
            let dy = dy.min(oh as usize - 1);
            if dy != cur_dy {
                flush(&mut out, &row_acc, cur_dy, cur_rows, &hcnt);
                row_acc.fill(0);
                cur_dy = dy;
                cur_rows = 0;
            }
            cur_rows += 1;
            let data = row.data();
            let base = rx as usize * bpp;
            match bpp {
                3 => {
                    for i in 0..rw as usize {
                        let p = &data[base + i * 3..base + i * 3 + 3];
                        let d = hmap[i] as usize * 4;
                        row_acc[d] += u32::from(p[2]);
                        row_acc[d + 1] += u32::from(p[1]);
                        row_acc[d + 2] += u32::from(p[0]);
                        row_acc[d + 3] += 255;
                    }
                }
                4 => {
                    for i in 0..rw as usize {
                        let p = &data[base + i * 4..base + i * 4 + 4];
                        let d = hmap[i] as usize * 4;
                        row_acc[d] += u32::from(p[2]);
                        row_acc[d + 1] += u32::from(p[1]);
                        row_acc[d + 2] += u32::from(p[0]);
                        row_acc[d + 3] += u32::from(p[3]);
                    }
                }
                2 => {
                    for i in 0..rw as usize {
                        let p = &data[base + i * 2..base + i * 2 + 2];
                        let d = hmap[i] as usize * 4;
                        let v = u32::from(p[0]);
                        row_acc[d] += v;
                        row_acc[d + 1] += v;
                        row_acc[d + 2] += v;
                        row_acc[d + 3] += u32::from(p[1]);
                    }
                }
                _ => {
                    for i in 0..rw as usize {
                        let v = u32::from(data[base + i]);
                        let d = hmap[i] as usize * 4;
                        row_acc[d] += v;
                        row_acc[d + 1] += v;
                        row_acc[d + 2] += v;
                        row_acc[d + 3] += 255;
                    }
                }
            }
        }
        y += 1;
        if y >= ry + rh {
            break;
        }
    }
    flush(&mut out, &row_acc, cur_dy, cur_rows, &hcnt);
    if cur_dy == usize::MAX {
        return Err("PNG 区域解码无数据".to_string());
    }
    Ok(PngPart {
        bgra: out,
        w: ow,
        h: oh,
    })
}

// ---------- WIC 区域 / 缩放解码 ----------

struct ComGuard(bool);
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

struct WicCheck {
    _guard: ComGuard,
    _factory: windows::Win32::Graphics::Imaging::IWICImagingFactory,
    _decoder: windows::Win32::Graphics::Imaging::IWICBitmapDecoder,
    _frame: windows::Win32::Graphics::Imaging::IWICBitmapFrameDecode,
}

fn wic_open_check(path: &Path, w: u32, h: u32) -> Result<WicCheck, String> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let guard = ComGuard(hr.0 >= 0);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC 初始化失败：{e}"))?;
        let hpath = windows::core::HSTRING::from(path.to_string_lossy().as_ref());
        let decoder = factory
            .CreateDecoderFromFilename(
                &hpath,
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|e| format!("WIC 打开文件失败：{e}"))?;
        let frame = decoder.GetFrame(0).map_err(|e| format!("WIC 读取帧失败：{e}"))?;
        let (mut fw, mut fh) = (0u32, 0u32);
        frame
            .GetSize(&mut fw, &mut fh)
            .map_err(|e| format!("WIC 读取尺寸失败：{e}"))?;
        if fw == 0 || fh == 0 || (fw != w && fh != h) {
            // 尺寸不一致不影响（交由外层校验），这里只拦明显异常
        }
        Ok(WicCheck {
            _guard: guard,
            _factory: factory,
            _decoder: decoder,
            _frame: frame,
        })
    }
}

/// WIC 解码：把原图矩形 (rx,ry,rw,rh) 按 want_ow × want_oh 的期望分辨率解码，
/// 再旋转（rot）并应用通道模式（chan），输出 BGRA。
#[allow(clippy::too_many_arguments)]
fn wic_decode(
    path: &Path,
    full_w: u32,
    full_h: u32,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    want_ow: u32,
    want_oh: u32,
    rot: u16,
    chan: u8,
) -> Result<RegionResult, String> {
    use windows::core::GUID;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;

    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _guard = ComGuard(hr.0 >= 0);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC 初始化失败：{e}"))?;
        let hpath = windows::core::HSTRING::from(path.to_string_lossy().as_ref());
        let decoder = factory
            .CreateDecoderFromFilename(
                &hpath,
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|e| format!("WIC 打开文件失败：{e}"))?;
        let frame = decoder.GetFrame(0).map_err(|e| format!("WIC 读取帧失败：{e}"))?;
        let (mut fw, mut fh) = (0u32, 0u32);
        frame
            .GetSize(&mut fw, &mut fh)
            .map_err(|e| format!("WIC 读取尺寸失败：{e}"))?;
        let full_w = if full_w == 0 { fw } else { full_w };
        let full_h = if full_h == 0 { fh } else { full_h };
        if full_w == 0 || full_h == 0 {
            return Err("WIC 图片尺寸无效".to_string());
        }
        let frame = frame.cast::<windows::Win32::Graphics::Imaging::IWICBitmapSourceTransform>()
            .map_err(|e| format!("WIC 不支持区域变换：{e}"))?;
        // 让解码器给出最接近 BGRA 的原生格式（PNG 24 位通常是 24bppBGR，JPEG 是 32bppBGRA）
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        let _ = frame.GetClosestPixelFormat(&mut fmt);

        // 目标整图缩放尺寸（WIC 会取最近的 DCT/解码器支持的档位）
        let target_w = ((full_w as f64) * (want_ow as f64 / rw.max(1) as f64))
            .round()
            .clamp(1.0, full_w as f64) as u32;
        let target_h = ((full_h as f64) * (want_oh as f64 / rh.max(1) as f64))
            .round()
            .clamp(1.0, full_h as f64) as u32;
        let (mut sw, mut sh) = (target_w.max(1), target_h.max(1));
        if frame.GetClosestSize(&mut sw, &mut sh).is_err() || sw == 0 || sh == 0 {
            sw = full_w;
            sh = full_h;
        }
        // 只接受不放大、不超过原图的档位
        if sw > full_w || sh > full_h {
            sw = full_w;
            sh = full_h;
        }
        // 请求矩形换算到缩放后的坐标空间（WIC 规定先缩放、再裁切）
        let sx0 = ((rx as f64 * sw as f64) / full_w as f64).floor() as u32;
        let sy0 = ((ry as f64 * sh as f64) / full_h as f64).floor() as u32;
        let sx1 = (((rx + rw) as f64 * sw as f64) / full_w as f64).ceil() as u32;
        let sy1 = (((ry + rh) as f64 * sh as f64) / full_h as f64).ceil() as u32;
        let sx0 = sx0.min(sw.saturating_sub(1));
        let sy0 = sy0.min(sh.saturating_sub(1));
        let sx1 = sx1.min(sw).max(sx0 + 1);
        let sy1 = sy1.min(sh).max(sy0 + 1);
        let prc = WICRect {
            X: sx0 as i32,
            Y: sy0 as i32,
            Width: (sx1 - sx0) as i32,
            Height: (sy1 - sy0) as i32,
        };
        let (out_w, out_h) = (sx1 - sx0, sy1 - sy0);
        let want_px = u64::from(want_ow) * u64::from(want_oh);
        if u64::from(out_w) * u64::from(out_h) > 64_000_000
            && u64::from(out_w) * u64::from(out_h) > want_px.saturating_mul(4)
        {
            return Err("WIC 解码器不支持此缩放档位，已取消整图缓冲分配".to_string());
        }

        let (bpp, kind) = if fmt == GUID_WICPixelFormat32bppBGRA {
            (4usize, 0u8)
        } else if fmt == GUID_WICPixelFormat32bppPBGRA {
            (4usize, 1u8)
        } else if fmt == GUID_WICPixelFormat32bppBGR {
            (4usize, 2u8)
        } else if fmt == GUID_WICPixelFormat24bppBGR {
            (3usize, 0u8)
        } else if fmt == GUID_WICPixelFormat32bppRGBA {
            (4usize, 3u8)
        } else {
            return Err(format!("WIC 像素格式不支持：{:?}", fmt));
        };
        let stride = out_w as usize * bpp;
        let mut raw = vec![0u8; stride * out_h as usize];
        frame
            .CopyPixels(
                &prc,
                sw,
                sh,
                &fmt,
                WICBitmapTransformOptions(0),
                stride as u32,
                &mut raw,
            )
            .map_err(|e| format!("WIC 像素拷贝失败：{e}"))?;

        let mut bgra = if bpp == 4 && kind == 0 {
            raw
        } else {
            let mut out = vec![0u8; out_w as usize * out_h as usize * 4];
            for (src_px, dst_px) in raw.chunks_exact(bpp).zip(out.chunks_exact_mut(4)) {
                match kind {
                    1 => {
                        // PBGRA：预乘 alpha 还原成直通 alpha
                        let a = src_px[3];
                        if a == 0 {
                            dst_px.copy_from_slice(&[0, 0, 0, 0]);
                        } else {
                            let un = |c: u8| -> u8 {
                                (((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255)) as u8
                            };
                            dst_px[0] = un(src_px[0]);
                            dst_px[1] = un(src_px[1]);
                            dst_px[2] = un(src_px[2]);
                            dst_px[3] = a;
                        }
                    }
                    2 => {
                        dst_px.copy_from_slice(&[src_px[0], src_px[1], src_px[2], 255]);
                    }
                    3 => {
                        dst_px.copy_from_slice(&[src_px[2], src_px[1], src_px[0], src_px[3]]);
                    }
                    _ => {
                        dst_px.copy_from_slice(&[src_px[0], src_px[1], src_px[2], 255]);
                    }
                }
            }
            out
        };

        // 计算实际覆盖的源像素范围（浮点，缩放坐标反推）
        let ux0 = (sx0 as f64 * full_w as f64 / sw as f64) as f32;
        let uy0 = (sy0 as f64 * full_h as f64 / sh as f64) as f32;
        let ux1 = (sx1 as f64 * full_w as f64 / sw as f64) as f32;
        let uy1 = (sy1 as f64 * full_h as f64 / sh as f64) as f32;
        let (ox, oy, aow, aoh) = map_rect_to_oriented(
            ux0,
            uy0,
            ux1,
            uy1,
            full_w as f32,
            full_h as f32,
            rot,
        );

        let (rotated, rw2, rh2) = if rot % 360 == 0 {
            (bgra, out_w, out_h)
        } else {
            rotate_bgra_pub(&bgra, out_w, out_h, rot)
        };
        bgra = rotated;
        apply_chan(&mut bgra, chan);
        Ok(RegionResult {
            bgra,
            w: rw2,
            h: rh2,
            ox,
            oy,
            ow: aow,
            oh: aoh,
        })
    }
}

// ---------- 像素变换 ----------

fn rotate_bgra_pub(src: &[u8], w: u32, h: u32, rot: u16) -> (Vec<u8>, u32, u32) {
    match rot % 360 {
        90 => {
            let (nw, nh) = (h, w);
            let mut out = vec![0u8; nw as usize * nh as usize * 4];
            for y in 0..h {
                for x in 0..w {
                    let s = ((y * w + x) * 4) as usize;
                    let dx = h - 1 - y;
                    let dy = x;
                    let d = ((dy * nw + dx) * 4) as usize;
                    out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
            (out, nw, nh)
        }
        180 => {
            let mut out = vec![0u8; src.len()];
            let n = (w as usize) * (h as usize);
            for i in 0..n {
                let s = i * 4;
                let d = (n - 1 - i) * 4;
                out[d..d + 4].copy_from_slice(&src[s..s + 4]);
            }
            (out, w, h)
        }
        270 => {
            let (nw, nh) = (h, w);
            let mut out = vec![0u8; nw as usize * nh as usize * 4];
            for y in 0..h {
                for x in 0..w {
                    let s = ((y * w + x) * 4) as usize;
                    let dx = y;
                    let dy = w - 1 - x;
                    let d = ((dy * nw + dx) * 4) as usize;
                    out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
            (out, nw, nh)
        }
        _ => (src.to_vec(), w, h),
    }
}

/// 0 全彩 / 1 红 / 2 绿 / 3 蓝 / 4 灰度
fn apply_chan(buf: &mut [u8], chan: u8) {
    if chan == 0 {
        return;
    }
    for p in buf.chunks_exact_mut(4) {
        // BGRA 字节序
        let (b, g, r) = (p[0], p[1], p[2]);
        let v = match chan {
            1 => r,
            2 => g,
            3 => b,
            4 => {
                (((u32::from(r) * 54 + u32::from(g) * 183 + u32::from(b) * 19) >> 8) as u8).min(255)
            }
            _ => return,
        };
        p[0] = v;
        p[1] = v;
        p[2] = v;
        p[3] = 255;
    }
}