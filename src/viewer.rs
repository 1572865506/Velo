//! 图片加载与目录遍历。

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use gpui::{Image, ImageFormat};

pub const EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "jpe", "jfif", "webp", "gif", "bmp", "ico", "tif", "tiff", "tga", "pnm", "ppm", "pgm",
    "pbm", "qoi", "dds", "hdr", "exr", "ff", "svg", "svgz", "emf",
    // 新一代格式
    "heic", "heif", "avif", "avifs", "jxl",
    // 工程文件（合成图预览）
    "psd", "psb",
    // 矢量 / 印前格式：EPS 与 Adobe Illustrator（PDF 兼容的 AI 在 app 里走 PDF 模式）
    "eps", "ai",
    // 文档（PDF 模式：多页 + 目录书签）
    "pdf",
    // 相机 RAW：DNG / 佳能 / 尼康 / 索尼 / 富士 / 松下 / 奥林巴斯 / 宾得 …
    "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "rw2", "orf", "pef",
    "srw", "3fr", "erf", "kdc", "mef", "mos", "mrw", "x3f", "iiq", "rwl", "dcr", "raw", "fff",
    "gpr", "pxn", "ra2", "rrf", "rwz",
];

fn is_heif_ext(ext: &str) -> bool {
    matches!(ext, "heic" | "heif")
}

fn is_avif_ext(ext: &str) -> bool {
    matches!(ext, "avif" | "avifs")
}

fn is_jxl_ext(ext: &str) -> bool {
    ext == "jxl"
}

fn is_psd_ext(ext: &str) -> bool {
    ext == "psd" || ext == "psb"
}

/// 需要专用解码器（不是 image crate / GPUI 原生）的格式
fn is_special_ext(ext: &str) -> bool {
    is_heif_ext(ext) || is_avif_ext(ext) || is_jxl_ext(ext) || is_psd_ext(ext)
}

/// 是不是相机 RAW 扩展名（这些格式很多是 TIFF 容器，绝不能交给 image crate 当 TIFF 解，
/// 否则只会读到 IFD0 里那张低分辨率缩略图）
pub fn is_raw_ext(ext: &str) -> bool {
    matches!(
        ext,
        "dng" | "cr2" | "cr3" | "crw" | "nef" | "nrw" | "arw" | "srf" | "sr2" | "raf" | "rw2"
            | "orf" | "pef" | "srw" | "3fr" | "erf" | "kdc" | "mef" | "mos" | "mrw" | "x3f"
            | "iiq" | "rwl" | "dcr" | "raw" | "fff" | "gpr" | "pxn" | "ra2" | "rrf" | "rwz"
    )
}

/// EPS / 传统 PostScript AI 的矢量显示列表（在 72 DPI 下建立一次，之后按任意区域/倍率重绘）
pub struct EpsDoc {
    list: stet::PsDisplayList,
    prepared: stet::PreparedDisplayList,
    page_w: f32,
    page_h: f32,
    dpi: f64,
}

impl EpsDoc {
    /// 按归一化区域 [u0,v0,u1,v1] 与输出像素尺寸重绘（输出像素即屏幕物理像素）
    fn render_frac(
        &self,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        out_w: u32,
        out_h: u32,
    ) -> Result<image::RgbaImage, String> {
        let vp_w = ((u1 - u0) as f64 * f64::from(self.page_w)).max(1e-6);
        let vp_h = ((v1 - v0) as f64 * f64::from(self.page_h)).max(1e-6);
        let vp_x = u0 as f64 * f64::from(self.page_w);
        let vp_y = v0 as f64 * f64::from(self.page_h);
        let mut rgba = stet::RegionRender::new(
            &self.list,
            &self.prepared,
            [vp_x, vp_y, vp_w, vp_h],
            out_w.max(1),
            out_h.max(1),
            self.dpi,
        )
        .render();
        // RegionRender 输出预乘 alpha，这里还原成非预乘 RGBA 便于统一编码 PNG
        for p in rgba.chunks_exact_mut(4) {
            let a = p[3];
            if a == 0 {
                p[0] = 0;
                p[1] = 0;
                p[2] = 0;
            } else if a != 255 {
                let un = |c: u8| -> u8 {
                    (((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255)) as u8
                };
                p[0] = un(p[0]);
                p[1] = un(p[1]);
                p[2] = un(p[2]);
            }
        }
        image::RgbaImage::from_raw(out_w.max(1), out_h.max(1), rgba)
            .ok_or_else(|| "EPS 局部渲染尺寸不匹配".to_string())
    }
}

/// Windows 增强型图元文件（EMF）：GDI+ 直接矢量重绘，不依赖外部组件
pub struct EmfDoc {
    path: PathBuf,
    /// GDI+ 给出的边界框 (x, y, width, height) 与单位（通常为像素）
    bounds: (f32, f32, f32, f32),
    unit: i32,
}

static GDIPLUS_TOKEN: OnceLock<usize> = OnceLock::new();
static GDIPLUS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn gdiplus_init() -> Result<(), String> {
    if GDIPLUS_TOKEN.get().is_some() {
        return Ok(());
    }
    let _g = GDIPLUS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if GDIPLUS_TOKEN.get().is_some() {
        return Ok(());
    }
    use windows::Win32::Graphics::GdiPlus::{GdiplusStartup, GdiplusStartupInput, GdiplusStartupOutput};
    unsafe {
        let mut token = 0usize;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: false.into(),
            SuppressExternalCodecs: false.into(),
        };
        let mut output = GdiplusStartupOutput::default();
        let st = GdiplusStartup(&mut token, &input, &mut output);
        if st.0 != 0 {
            return Err(format!("GDI+ 初始化失败（状态 {}）", st.0));
        }
        let _ = GDIPLUS_TOKEN.set(token);
    }
    Ok(())
}

fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

impl EmfDoc {
    fn open(path: &Path) -> Result<Self, String> {
        gdiplus_init()?;
        use windows::core::PCWSTR;
        use windows::Win32::Graphics::GdiPlus::{
            GdipDisposeImage, GdipGetImageBounds, GdipLoadImageFromFile, GpImage, RectF, Unit,
        };
        let wide = wide_path(path);
        unsafe {
            let mut image: *mut GpImage = std::ptr::null_mut();
            let st = GdipLoadImageFromFile(PCWSTR(wide.as_ptr()), &mut image);
            if st.0 != 0 || image.is_null() {
                return Err(format!("EMF 打开失败（状态 {}）", st.0));
            }
            let mut b = RectF::default();
            let mut unit = Unit(0);
            let st = GdipGetImageBounds(image, &mut b, &mut unit);
            let _ = GdipDisposeImage(image);
            if st.0 != 0 {
                return Err(format!("EMF 边界读取失败（状态 {}）", st.0));
            }
            if !(b.Width > 0.0 && b.Height > 0.0) {
                return Err("EMF 尺寸无效".to_string());
            }
            Ok(Self {
                path: path.to_path_buf(),
                bounds: (b.X, b.Y, b.Width, b.Height),
                unit: unit.0,
            })
        }
    }

    /// 逻辑尺寸（按 96 DPI 换算出像素）
    fn logical_size(&self) -> (u32, u32) {
        let k = match self.unit {
            3 => 96.0 / 72.0,     // UnitPoint
            4 => 96.0,            // UnitInch
            6 => 96.0 / 25.4,     // UnitMillimeter
            5 => 300.0 / 96.0,    // UnitDocument（常见 300 DPI）
            _ => 1.0,             // UnitPixel / UnitDisplay / UnitWorld
        };
        let w = (self.bounds.2 * k).round().max(1.0) as u32;
        let h = (self.bounds.3 * k).round().max(1.0) as u32;
        (w, h)
    }

    fn render_frac(
        &self,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        out_w: u32,
        out_h: u32,
    ) -> Result<image::RgbaImage, String> {
        gdiplus_init()?;
        use windows::core::PCWSTR;
        use windows::Win32::Graphics::GdiPlus::{
            BitmapData, CompositingQualityHighQuality, FlushIntentionSync, GdipBitmapLockBits,
            GdipBitmapUnlockBits, GdipCreateBitmapFromScan0, GdipDeleteGraphics,
            GdipDisposeImage, GdipDrawImageRectRect, GdipFlush, GdipGetImageGraphicsContext,
            GdipGraphicsClear, GdipLoadImageFromFile, GdipSetCompositingQuality,
            GdipSetInterpolationMode, GdipSetPixelOffsetMode, GdipSetSmoothingMode, GpBitmap,
            GpGraphics, GpImage, InterpolationModeHighQualityBicubic, PixelOffsetModeHighQuality,
            Rect, SmoothingModeAntiAlias, Unit,
        };
        let out_w = out_w.max(1);
        let out_h = out_h.max(1);
        if out_w > 16384 || out_h > 16384 {
            return Err("EMF 局部渲染尺寸过大".to_string());
        }
        let (bx, by, bw, bh) = self.bounds;
        let sx = bx + u0 * bw;
        let sy = by + v0 * bh;
        let sw = ((u1 - u0) * bw).max(1e-4);
        let sh = ((v1 - v0) * bh).max(1e-4);
        let unit = Unit(self.unit);
        let wide = wide_path(&self.path);
        unsafe {
            let mut image: *mut GpImage = std::ptr::null_mut();
            let st = GdipLoadImageFromFile(PCWSTR(wide.as_ptr()), &mut image);
            if st.0 != 0 || image.is_null() {
                return Err(format!("EMF 打开失败（状态 {}）", st.0));
            }
            let mut bmp: *mut GpBitmap = std::ptr::null_mut();
            // PixelFormat32bppARGB = 0x0026200A
            let st = GdipCreateBitmapFromScan0(
                out_w as i32,
                out_h as i32,
                0,
                0x0026200A,
                None,
                &mut bmp,
            );
            if st.0 != 0 || bmp.is_null() {
                let _ = GdipDisposeImage(image);
                return Err(format!("EMF 位图创建失败（状态 {}）", st.0));
            }
            let mut g: *mut GpGraphics = std::ptr::null_mut();
            let st = GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut g);
            if st.0 != 0 || g.is_null() {
                let _ = GdipDisposeImage(bmp as *mut GpImage);
                let _ = GdipDisposeImage(image);
                return Err(format!("EMF 画布创建失败（状态 {}）", st.0));
            }
            let _ = GdipGraphicsClear(g, 0x00000000);
            let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            let _ = GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
            let _ = GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
            let _ = GdipSetCompositingQuality(g, CompositingQualityHighQuality);
            let st = GdipDrawImageRectRect(
                g,
                image,
                0.0,
                0.0,
                out_w as f32,
                out_h as f32,
                sx,
                sy,
                sw,
                sh,
                unit,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            );
            let _ = GdipFlush(g, FlushIntentionSync);
            let _ = GdipDeleteGraphics(g);
            if st.0 != 0 {
                let _ = GdipDisposeImage(bmp as *mut GpImage);
                let _ = GdipDisposeImage(image);
                return Err(format!("EMF 绘制失败（状态 {}）", st.0));
            }
            let rect = Rect {
                X: 0,
                Y: 0,
                Width: out_w as i32,
                Height: out_h as i32,
            };
            let mut data = BitmapData::default();
            let st = GdipBitmapLockBits(bmp, &rect, 1 /* ImageLockModeRead */, 0x0026200A, &mut data);
            if st.0 != 0 || data.Scan0.is_null() {
                let _ = GdipDisposeImage(bmp as *mut GpImage);
                let _ = GdipDisposeImage(image);
                return Err(format!("EMF 像素读取失败（状态 {}）", st.0));
            }
            let mut out = vec![0u8; out_w as usize * out_h as usize * 4];
            for y in 0..out_h as usize {
                let src = (data.Scan0 as *const u8).offset(y as isize * data.Stride as isize);
                let dst = &mut out[y * out_w as usize * 4..(y + 1) * out_w as usize * 4];
                std::ptr::copy_nonoverlapping(src, dst.as_mut_ptr(), dst.len());
            }
            let _ = GdipBitmapUnlockBits(bmp, &mut data);
            let _ = GdipDisposeImage(bmp as *mut GpImage);
            let _ = GdipDisposeImage(image);
            // GDI+ 32bppARGB 在内存里是 B,G,R,A，转成统一的 RGBA
            for p in out.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
            image::RgbaImage::from_raw(out_w, out_h, out)
                .ok_or_else(|| "EMF 渲染尺寸不匹配".to_string())
        }
    }
}

enum VectorBackend {
    Svg(Arc<resvg::usvg::Tree>),
    Eps(Arc<EpsDoc>),
    Emf(Arc<EmfDoc>),
}

/// 矢量源文件（SVG / EPS / 传统 AI）：放大超过初始位图分辨率后，
/// 按当前视口可见区域重新光栅化到屏幕物理像素，保证高倍缩放仍然清晰。
pub struct VectorSource {
    backend: VectorBackend,
    /// 文件固有逻辑尺寸（与 Loaded.width / height 一致）
    pub w: f32,
    pub h: f32,
    /// 初始整页位图的实际像素尺寸
    pub base_px: (u32, u32),
}

impl VectorSource {
    /// 重绘归一化区域 [u0,v0,u1,v1] 到 out_w × out_h 像素
    pub fn render_frac(
        &self,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        out_w: u32,
        out_h: u32,
    ) -> Result<image::RgbaImage, String> {
        let out_w = out_w.max(1);
        let out_h = out_h.max(1);
        match &self.backend {
            VectorBackend::Eps(doc) => doc.render_frac(u0, v0, u1, v1, out_w, out_h),
            VectorBackend::Emf(doc) => doc.render_frac(u0, v0, u1, v1, out_w, out_h),
            VectorBackend::Svg(tree) => {
                let size = tree.size();
                let lw = size.width();
                let lh = size.height();
                let rx = u0 * lw;
                let ry = v0 * lh;
                let rw = ((u1 - u0) * lw).max(1e-4);
                let rh = ((v1 - v0) * lh).max(1e-4);
                let sx = out_w as f32 / rw;
                let sy = out_h as f32 / rh;
                let mut pixmap = resvg::tiny_skia::Pixmap::new(out_w, out_h)
                    .ok_or_else(|| "SVG 局部光栅化失败：内存不足".to_string())?;
                resvg::render(
                    tree,
                    resvg::tiny_skia::Transform::from_row(sx, 0.0, 0.0, sy, -rx * sx, -ry * sy),
                    &mut pixmap.as_mut(),
                );
                let data = pixmap.data();
                let mut out = Vec::with_capacity(data.len());
                for p in data.chunks_exact(4) {
                    let a = p[3];
                    if a == 0 {
                        out.extend_from_slice(&[0, 0, 0, 0]);
                    } else if a == 255 {
                        out.extend_from_slice(p);
                    } else {
                        let un = |c: u8| -> u8 {
                            (((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255)) as u8
                        };
                        out.extend_from_slice(&[un(p[0]), un(p[1]), un(p[2]), a]);
                    }
                }
                image::RgbaImage::from_raw(out_w, out_h, out)
                    .ok_or_else(|| "SVG 局部渲染尺寸不匹配".to_string())
            }
        }
    }
}

#[derive(Clone)]
pub struct Loaded {
    pub image: Arc<Image>,
    pub width: u32,
    pub height: u32,
    /// 原始文件体积
    pub bytes: u64,
    pub format: &'static str,
    /// SVG / EPS / 传统 AI 保留矢量源，用于高倍缩放时局部重绘
    pub vector: Option<Arc<VectorSource>>,
    /// 大图分块渲染源（仅超过像素阈值的大 JPG / PNG 有值）
    pub tiled: Option<Arc<crate::tiled::TiledSource>>,
}

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// 上一张 / 下一张切换时的文件分组：
/// 普通图片（PNG / JPG / WebP / GIF / RAW / SVG …）互相切换，
/// 但不会混入 PDF、PSD/PSB 工程文件或 EPS/AI 矢量印前文件。
/// - 1 = 普通图片 / 照片
/// - 2 = Photoshop 工程文件（PSD / PSB）
/// - 3 = PDF 文档
/// - 4 = EPS / Adobe AI 矢量文件
pub fn nav_group(ext: &str) -> u8 {
    match ext {
        "psd" | "psb" => 2,
        "pdf" => 3,
        "eps" | "ai" => 4,
        _ => 1,
    }
}

/// 当前文件同目录下、与它同属一个切换分组的所有文件，按文件名排序。
pub fn siblings(path: &Path) -> Vec<PathBuf> {
    let dir = match path.parent() {
        Some(d) => d,
        None => return vec![path.to_path_buf()],
    };
    let cur_group = nav_group(&ext_of(path));
    let mut list: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file() && is_image(p) && nav_group(&ext_of(p)) == cur_group
                })
                .collect()
        })
        .unwrap_or_default();
    list.sort_by(|a, b| {
        a.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
            .cmp(&b.file_name().unwrap_or_default().to_string_lossy().to_lowercase())
    });
    if list.is_empty() {
        list.push(path.to_path_buf());
    }
    list
}

fn format_of(ext: &str) -> Option<(&'static str, ImageFormat)> {
    Some(match ext {
        "png" => ("PNG", ImageFormat::Png),
        "jpg" | "jpeg" | "jpe" | "jfif" => ("JPEG", ImageFormat::Jpeg),
        "webp" => ("WebP", ImageFormat::Webp),
        "gif" => ("GIF", ImageFormat::Gif),
        "bmp" => ("BMP", ImageFormat::Bmp),
        "ico" => ("ICO", ImageFormat::Ico),
        "tif" | "tiff" => ("TIFF", ImageFormat::Tiff),
        _ => return None,
    })
}

/// 读出图片：
/// - RAW 相机文件走 flashraw 完整显影（解马赛克 / 白平衡 / 色彩矩阵 / 色调曲线 → sRGB RGBA），
///   不再落到 image crate 的 TIFF 解码器只拿到内嵌缩略图；
/// - SVG 走 resvg 按矢量重新光栅化到高分辨率，不再让 GPUI 自己按缩略图尺寸画；
/// - 其余 GPUI 原生能解的格式直传字节，剩下的交给 image crate 转 PNG。
pub fn load(path: &Path) -> Result<Loaded, String> {
    if is_psd_ext(&ext_of(path)) {
        return load_psd_with_stats(path).0;
    }
    let raw = std::fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
    let byte_len = raw.len() as u64;
    let ext = ext_of(path);

    if is_raw_ext(&ext) {
        return load_raw_pair(&raw, byte_len, &ext).map(|p| p.0);
    }
    if ext == "svg" || ext == "svgz" {
        return svg_loaded(&raw, byte_len, path);
    }
    if ext == "eps" || ext == "ai" {
        return postscript_loaded(&raw, byte_len, &ext);
    }

    // 先量尺寸（失败不致命，后面再兜底）
    let dims = image::ImageReader::open(path)
        .ok()
        .and_then(|r| r.with_guessed_format().ok())
        .and_then(|r| r.into_dimensions().ok());

    // 带非 sRGB 的 ICC 时必须走像素路径：先按 profile 转到 sRGB，再交给 GPUI
    let managed = icc_profile(&raw, &ext);

    if let Some((label, fmt)) = format_of(&ext) {
        if let Some((w, h)) = dims {
            if let Some(p) = managed.filter(|p| p.needs_transform()) {
                let mut buf = decode(&raw, &ext)?.to_rgba8();
                p.apply(buf.as_mut());
                return Ok(Loaded {
                    image: encode_png(&buf),
                    width: w,
                    height: h,
                    bytes: byte_len,
                    format: label,
                    vector: None,
                    tiled: None,
                });
            }
            return Ok(Loaded {
                image: Arc::new(Image::from_bytes(fmt, raw)),
                width: w,
                height: h,
                bytes: byte_len,
                format: label,
                vector: None,
                tiled: None,
            });
        }
    }

    // 兜底：image crate 解码 → 内存里转 PNG
    let mut buf = decode(&raw, &ext)?.to_rgba8();
    if let Some(p) = managed.filter(|p| p.needs_transform()) {
        p.apply(buf.as_mut());
    }
    let (w, h) = (buf.width(), buf.height());
    let label = if ext.is_empty() {
        "图片".to_string()
    } else {
        ext.to_ascii_uppercase()
    };
    Ok(Loaded {
        image: encode_png(&buf),
        width: w,
        height: h,
        bytes: byte_len,
        format: Box::leak(label.into_boxed_str()),
        vector: None,
        tiled: None,
    })
}

/// 普通静态格式：常见格式只读文件头拿到尺寸/位深/通道/DPI 等信息，
/// 原文件字节直接交给 GPUI 后台解码，避免这里先完整解码一遍；
/// 直方图在大图首次打开时延迟到图片信息栏展开后再后台计算。
/// 需要 ICC 转 sRGB 或 GPUI 不支持的格式才走完整解码。
fn standard_pair(raw: Vec<u8>, byte_len: u64, ext: &str) -> Result<(Loaded, Stats), String> {
    let managed = icc_profile(&raw, ext).filter(|p| p.needs_transform());

    if let Some((label, fmt)) = format_of(ext) {
        if managed.is_none() {
            if let Some(((w, h), stats)) = stats_from_header(&raw, ext) {
                return Ok((
                    Loaded {
                        image: Arc::new(Image::from_bytes(fmt, raw)),
                        width: w,
                        height: h,
                        bytes: byte_len,
                        format: label,
                        vector: None,
                        tiled: None,
                    },
                    stats,
                ));
            }
        }
    }

    let img = decode(&raw, ext)?;
    let (w, h) = (img.width(), img.height());
    let stats = stats_from_image(&img, &raw, ext);

    if let Some((label, fmt)) = format_of(ext) {
        if let Some(p) = managed {
            let mut buf = img.to_rgba8();
            p.apply(buf.as_mut());
            return Ok((
                Loaded {
                    image: encode_png(&buf),
                    width: w,
                    height: h,
                    bytes: byte_len,
                    format: label,
                    vector: None,
                    tiled: None,
                },
                stats,
            ));
        }
        return Ok((
            Loaded {
                image: Arc::new(Image::from_bytes(fmt, raw)),
                width: w,
                height: h,
                bytes: byte_len,
                format: label,
                vector: None,
                tiled: None,
            },
            stats,
        ));
    }

    // 兜底：image crate 解码 → 内存里转 PNG（像素已经解出来了，直接复用）
    let mut buf = img.to_rgba8();
    if let Some(p) = managed {
        p.apply(buf.as_mut());
    }
    let label = if ext.is_empty() {
        "图片".to_string()
    } else {
        ext.to_ascii_uppercase()
    };
    Ok((
        Loaded {
            image: encode_png(&buf),
            width: w,
            height: h,
            bytes: byte_len,
            format: Box::leak(label.into_boxed_str()),
            vector: None,
            tiled: None,
        },
        stats,
    ))
}

/// 大图（超大 JPG / PNG）分块渲染载入：只生成低清概览并返回分块渲染源，
/// 后续只按视口解码可见区域，避免把上亿像素整张展开成 RGBA 常驻内存。
/// 返回 None 表示不适合/不支持分块渲染，调用方回退到普通整图路径。
/// 读取文件开头的一段字节（只用于解析头部/元数据，不把上 GB 文件整个读进内存）
fn read_file_prefix(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("读取失败：{e}"))?;
    let mut buf = vec![0u8; limit];
    let mut n = 0;
    while n < limit {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) => return Err(format!("读取失败：{e}")),
        }
    }
    buf.truncate(n);
    Ok(buf)
}

fn try_load_tiled_with_stats(
    path: &Path,
    ext: &str,
) -> Option<(Result<Loaded, String>, Option<Stats>, Option<Anim>)> {
    let byte_len = std::fs::metadata(path).ok()?.len();
    if ext == "tif" || ext == "tiff" {
        let info = crate::tiff::probe_file(path).ok()?;
        let (w, h) = (info.width, info.height);
        if u64::from(w) * u64::from(h) < crate::tiled::TILED_PIXEL_THRESHOLD {
            return None;
        }
        let src = match crate::tiled::load_source(path, ext, w, h) {
            Ok(s) => Arc::new(s),
            Err(_) => return None,
        };
        let bits = info.bits_per_sample.first().copied().unwrap_or(8);
        let spp = info.samples_per_pixel.max(1);
        let (color, has_alpha) = match (info.photometric, spp) {
            (2, 3) => ("RGB", false),
            (2, 4) => ("RGBA", true),
            (2, _) => ("RGB", false),
            (0 | 1, 1) => ("灰度", false),
            (0 | 1, 2) => ("灰度 + Alpha", true),
            (3, _) => ("调色板索引", false),
            (5, _) => ("RGB（CMYK）", false),
            (6, _) => ("RGB（YCbCr）", false),
            _ => ("RGB", false),
        };
        let mut stats = Stats {
            bit_depth: bits.min(255) as u8,
            channels: spp.min(255) as u8,
            color,
            has_alpha,
            dpi: info.dpi,
            megapixels: (w as f32 * h as f32) / 1_000_000.0,
            ratio: ratio_text(w, h),
            hist: [vec![0; HIST_BINS], vec![0; HIST_BINS], vec![0; HIST_BINS]],
            hist_gray: vec![0; HIST_BINS],
            hist_max: 0,
            extra: Vec::new(),
            is_raw: false,
        };
        let mut rgba = src.overview_bgra.clone();
        for p in rgba.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        if let Some(buf) = image::RgbaImage::from_raw(src.overview_w, src.overview_h, rgba) {
            let (hist, hist_gray, hist_max) =
                histogram_from_image(&image::DynamicImage::ImageRgba8(buf));
            stats.hist = hist;
            stats.hist_gray = hist_gray;
            stats.hist_max = hist_max;
        }
        let comp = match info.compression {
            1 | 0 => "无压缩",
            5 => "无损 · LZW",
            7 => "有损 · JPEG",
            8 | 32946 => "无损 · Deflate",
            32773 => "无损 · PackBits",
            2 => "CCITT RLE",
            _ => "其它",
        };
        let icc = if info.icc_profile.is_some() {
            "ICC 有（分块解码未转换）"
        } else {
            "ICC 无"
        };
        stats.extra.push((
            "色彩空间",
            match info.photometric {
                5 => format!("CMYK · {icc}"),
                6 => format!("YCbCr · {icc}"),
                3 => format!("调色板索引 · {icc}"),
                _ => format!("sRGB（推定） · {icc}"),
            },
        ));
        stats.extra.push(("压缩", comp.to_string()));
        stats.extra.push((
            "渲染",
            "大图分块按需解码 · 仅保留当前视口像素".to_string(),
        ));
        let placeholder = encode_png(&image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([0, 0, 0, 0]),
        ));
        return Some((
            Ok(Loaded {
                image: placeholder,
                width: w,
                height: h,
                bytes: byte_len,
                format: "TIFF",
                vector: None,
                tiled: Some(src),
            }),
            Some(stats),
            None,
        ));
    }

    // 大 JPG / PNG 只读文件头一段做统计和 ICC 检查，避免把几百 MB 文件整体读入内存
    let prefix_len = (byte_len as usize).min(8 * 1024 * 1024);
    let head = read_file_prefix(path, prefix_len).ok()?;
    // 非 sRGB 的 ICC 需要整图像素做色彩转换，暂不进入分块路径（回退普通路径保持颜色正确）
    if icc_profile(&head, ext).is_some_and(|p| p.needs_transform()) {
        return None;
    }
    if ext == "png" && head.len() > 29 {
        // 隔行扫描 PNG 的逐行流式降采样不可用；APNG 动图需要逐帧合成
        let interlace = head[28];
        let has_actl = head.windows(4).any(|w| w == b"acTL");
        if interlace != 0 || has_actl {
            return None;
        }
    }
    let ((w, h), mut stats) = stats_from_header(&head, ext)?;
    if u64::from(w) * u64::from(h) < crate::tiled::TILED_PIXEL_THRESHOLD {
        return None;
    }
    drop(head);
    let src = match crate::tiled::load_source(path, ext, w, h) {
        Ok(s) => Arc::new(s),
        Err(_) => return None,
    };
    // 直方图用概览图算，避免为了信息栏再整图解码一次
    let mut rgba = src.overview_bgra.clone();
    for p in rgba.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    if let Some(buf) = image::RgbaImage::from_raw(src.overview_w, src.overview_h, rgba) {
        let (hist, hist_gray, hist_max) =
            histogram_from_image(&image::DynamicImage::ImageRgba8(buf));
        stats.hist = hist;
        stats.hist_gray = hist_gray;
        stats.hist_max = hist_max;
    }
    stats.extra.push((
        "渲染",
        "大图分块按需解码 · 仅保留当前视口像素".to_string(),
    ));
    let label = if ext == "png" { "PNG" } else { "JPEG" };
    let placeholder = encode_png(&image::RgbaImage::from_pixel(
        1,
        1,
        image::Rgba([0, 0, 0, 0]),
    ));
    Some((
        Ok(Loaded {
            image: placeholder,
            width: w,
            height: h,
            bytes: byte_len,
            format: label,
            vector: None,
            tiled: Some(src),
        }),
        Some(stats),
        None,
    ))
}

/// 一次载入同时拿到图片、统计和动图帧：
/// 文件只读一遍；普通格式只解码一遍；动图帧复用同一份原始字节。
pub fn load_with_stats(path: &Path) -> (Result<Loaded, String>, Option<Stats>, Option<Anim>) {
    let ext = ext_of(path);
    // 超大 JPG / PNG 走分块渲染（按视口解码），不整图展开
    if crate::tiled::is_large_candidate(path) {
        if let Some(res) = try_load_tiled_with_stats(path, &ext) {
            return res;
        }
    }
    // PSD：专用流式读取器，只解析文件头 + 图像资源，直接跳过可能高达数 GB 的图层数据，
    // 不再把整个文件读进内存，也不会解析图层导致大工程文件闪退。
    if is_psd_ext(&ext) {
        return load_psd_with_stats(path);
    }
    if ext == "emf" {
        let byte_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        return (emf_loaded(path, byte_len), None, None);
    }
    if ext == "tif" || ext == "tiff" {
        // 超大 TIFF 走分块渲染失败时，给出明确错误而不是把上 GB 文件交给 GPUI 整图解码后白屏
        if let Ok(info) = crate::tiff::probe_file(path) {
            if u64::from(info.width) * u64::from(info.height) >= crate::tiled::TILED_PIXEL_THRESHOLD
                && crate::tiff::TiffFast::from_info(path, info).is_none()
            {
                // 分块路径已在前面尝试过一次，这里不再重复尝试；给出明确错误，避免整图解码白屏
                return (
                    Err("该 TIFF 文件过大且使用了暂不支持的压缩/平铺布局，无法整图解码".to_string()),
                    None,
                    None,
                );
            }
        }
    }
    let raw = match std::fs::read(path) {
        Ok(r) => r,
        Err(e) => return (Err(format!("读取失败：{e}")), None, None),
    };
    let byte_len = raw.len() as u64;

    if is_raw_ext(&ext) {
        return match load_raw_pair(&raw, byte_len, &ext) {
            Ok((loaded, stats)) => (Ok(loaded), Some(stats), None),
            Err(e) => (Err(e), None, None),
        };
    }
    if ext == "svg" || ext == "svgz" {
        return (svg_loaded(&raw, byte_len, path), None, None);
    }
    if ext == "eps" || ext == "ai" {
        return (postscript_loaded(&raw, byte_len, &ext), None, None);
    }
    if is_special_ext(&ext) {
        return match load_special_pair(&raw, byte_len, &ext) {
            Ok((loaded, stats)) => (Ok(loaded), Some(stats), None),
            Err(e) => (Err(e), None, None),
        };
    }

    let anim = anim_frames_from_raw(&raw, &ext);
    match standard_pair(raw, byte_len, &ext) {
        Ok((loaded, stats)) => (Ok(loaded), Some(stats), anim),
        Err(e) => (Err(e), None, anim),
    }
}

/// 按容器把 ICC 抠出来并解析（没有 profile / 解析不了就是 None）
pub fn icc_profile(raw: &[u8], ext: &str) -> Option<crate::icc::Profile> {
    let bytes = match ext {
        "png" => crate::icc::extract_png(raw),
        "jpg" | "jpeg" => crate::icc::extract_jpeg(raw),
        "webp" => crate::icc::extract_webp(raw),
        "tif" | "tiff" => crate::icc::extract_tiff(raw),
        _ => None,
    }?;
    crate::icc::parse(&bytes)
}

/// RGBA8 → PNG 字节（可跨线程传递的纯数据）
pub fn encode_png_bytes(buf: &image::RgbaImage) -> Vec<u8> {
    let (w, h) = (buf.width(), buf.height());
    let mut png: Vec<u8> = Vec::with_capacity((w as usize * h as usize / 6).max(4096));
    {
        use image::{ExtendedColorType, ImageEncoder};
        let enc = image::codecs::png::PngEncoder::new_with_quality(
            std::io::Cursor::new(&mut png),
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Adaptive,
        );
        let _ = enc.write_image(buf.as_raw(), w, h, ExtendedColorType::Rgba8);
    }
    png
}

/// RGBA8 → 内存 PNG（GPUI 只吃编码后的字节）
pub fn encode_png(buf: &image::RgbaImage) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Png, encode_png_bytes(buf)))
}

/// 把原图按当前旋转 / 通道状态解码成 RGBA 工作像素，供编辑模式使用。
/// 默认（无旋转、全彩）直接解码一次，跳过「转 PNG 再解码回来」的往返。
/// PSD 旋转 / 通道变换时使用的快速预览像素（合成图降采样或内嵌缩略图）
fn psd_preview_rgba(path: &Path) -> Result<image::RgbaImage, String> {
    let meta = parse_psd_meta(path)?;
    match psd_decode_preview(path, &meta) {
        Ok((buf, _, _)) => Ok(buf),
        Err(e) => {
            if let Some(jpeg) = meta.thumbnail.as_ref() {
                image::load_from_memory(jpeg)
                    .map(|im| im.to_rgba8())
                    .map_err(|err| format!("PSD 缩略图解码失败：{err}"))
            } else {
                Err(format!("PSD 打开失败：{e}"))
            }
        }
    }
}

pub fn edit_work_buffer(path: &Path, rot: u16, ch: Channel) -> Result<image::RgbaImage, String> {
    if is_psd_ext(&ext_of(path)) {
        return Err("PSD 工程文件暂不支持直接编辑，请另存为 PNG 后再编辑".to_string());
    }
    if i32::from(rot) % 360 == 0 && ch == Channel::Rgb {
        let ext = ext_of(path);
        let raw = std::fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
        let (mut buf, managed) = if is_raw_ext(&ext) {
            (decode_raw(&raw)?.buf, false)
        } else if ext == "svg" {
            (render_svg(&raw, path)?.0, false)
        } else {
            (decode(&raw, &ext)?.to_rgba8(), true)
        };
        if managed {
            if let Some(p) = icc_profile(&raw, &ext) {
                if p.needs_transform() {
                    p.apply(buf.as_mut());
                }
            }
        }
        return Ok(buf);
    }
    let png = transform_png(path, rot, ch)?;
    image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .map(|im| im.to_rgba8())
        .map_err(|e| format!("读取编辑图像失败：{e}"))
}

/// 原格式是否适合直接覆盖保存（矢量 / RAW / 动图容器等只允许另存为 PNG 等格式）
pub fn can_overwrite_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tif" | "tiff" | "tga" | "qoi"
    )
}

/// 把编辑后的 RGBA 像素按目标扩展名保存
pub fn save_rgba_as(buf: &image::RgbaImage, path: &Path) -> Result<(), String> {
    use image::ImageFormat as Fmt;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let fmt = match ext.as_str() {
        "png" => Fmt::Png,
        "jpg" | "jpeg" => Fmt::Jpeg,
        "webp" => Fmt::WebP,
        "bmp" => Fmt::Bmp,
        "tif" | "tiff" => Fmt::Tiff,
        "tga" => Fmt::Tga,
        "qoi" => Fmt::Qoi,
        _ => {
            return Err(format!(
                "不支持的保存格式 .{ext}（支持 PNG / JPEG / WebP / BMP / TIFF / TGA / QOI）"
            ))
        }
    };
    let img = if matches!(fmt, Fmt::Jpeg) {
        // JPEG 不支持透明：把透明区域铺到白色底上
        let rgb = image::RgbImage::from_fn(buf.width(), buf.height(), |x, y| {
            let p = buf.get_pixel(x, y);
            let a = u32::from(p[3]);
            let blend = |c: u8| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8;
            image::Rgb([blend(p[0]), blend(p[1]), blend(p[2])])
        });
        image::DynamicImage::ImageRgb8(rgb)
    } else {
        image::DynamicImage::ImageRgba8(buf.clone())
    };
    img.save_with_format(path, fmt)
        .map_err(|e| format!("写入文件失败：{e}"))
}

pub fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{:.2} MB", b / (KB * KB))
    }
}

// ---------- 解码（load / 统计 / 旋转共用） ----------

fn ext_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// 解码成 DynamicImage。TGA / QOI / DDS 这类没有可靠文件头的格式按扩展名兜底。
pub fn decode(raw: &[u8], ext: &str) -> Result<image::DynamicImage, String> {
    // JXL 是容器包装的码流；扩展名兜底时 image crate 不认识，交给 jxl 集成解码器
    match ext {
        "eps" | "ai" => {
            let buf = postscript_rgba(raw, ext)?;
            return Ok(image::DynamicImage::ImageRgba8(buf));
        }
        _ if is_heif_ext(ext) => {
            let img = heif_oxide::decode_bytes(raw).map_err(|e| format!("HEIC 解码失败：{e}"))?;
            let (w, h) = (img.width, img.height);
            let data = img.to_rgba8();
            let buf = image::RgbaImage::from_raw(w, h, data)
                .ok_or_else(|| "HEIC 解码尺寸不匹配".to_string())?;
            return Ok(image::DynamicImage::ImageRgba8(buf));
        }
        _ if is_avif_ext(ext) => {
            let img = oxideav_avif::decode(raw).map_err(|e| format!("AVIF 解码失败：{e}"))?;
            let (w, h) = (img.width(), img.height());
            let data = img.to_rgba8();
            let buf = image::RgbaImage::from_raw(w, h, data)
                .ok_or_else(|| "AVIF 解码尺寸不匹配".to_string())?;
            return Ok(image::DynamicImage::ImageRgba8(buf));
        }
        _ if is_jxl_ext(ext) => {
            let dec = jxl_image_rs_integration::JxlDecoder::new(std::io::Cursor::new(raw))
                .map_err(|e| format!("JPEG XL 解码失败：{e}"))?;
            let img = image::DynamicImage::from_decoder(dec)
                .map_err(|e| format!("JPEG XL 解码失败：{e}"))?;
            return Ok(img);
        }
        _ if is_psd_ext(ext) => {
            let psd = psd::Psd::from_bytes(raw).map_err(|e| format!("PSD 解析失败：{e}"))?;
            let (w, h) = (psd.width(), psd.height());
            let data = psd.rgba();
            let buf = image::RgbaImage::from_raw(w, h, data)
                .ok_or_else(|| "PSD 合成图尺寸不匹配".to_string())?;
            return Ok(image::DynamicImage::ImageRgba8(buf));
        }
        _ => {}
    }
    match image::guess_format(raw) {
        Ok(f) => image::load_from_memory_with_format(raw, f)
            .map_err(|e| format!("不支持的格式：{e}")),
        Err(_) => match image::ImageFormat::from_extension(ext) {
            Some(f) => image::load_from_memory_with_format(raw, f)
                .map_err(|e| format!("不支持的格式：{e}")),
            None => Err(format!("不支持的格式：{ext}")),
        },
    }
}

// ---------- 色彩通道 ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    /// 原始彩色
    Rgb,
    Red,
    Green,
    Blue,
    /// 按亮度转灰
    Gray,
}

impl Channel {
    pub const ALL: [Channel; 5] = [
        Channel::Rgb,
        Channel::Red,
        Channel::Green,
        Channel::Blue,
        Channel::Gray,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Channel::Rgb => "全彩",
            Channel::Red => "红",
            Channel::Green => "绿",
            Channel::Blue => "蓝",
            Channel::Gray => "灰度",
        }
    }
}

#[inline]
fn luma(r: u8, g: u8, b: u8) -> u8 {
    (((u32::from(r) * 54 + u32::from(g) * 183 + u32::from(b) * 19) >> 8) as u8).min(255)
}

// ---------- 元数据 + 直方图 ----------

/// 直方图桶数（三个通道共用）
pub const HIST_BINS: usize = 48;

#[derive(Clone)]
pub struct Stats {
    /// 每通道位数（8 / 16 / 32）
    pub bit_depth: u8,
    /// 通道数 1–4
    pub channels: u8,
    /// RGB / RGBA / 灰度 / 灰度 + Alpha
    pub color: &'static str,
    pub has_alpha: bool,
    /// 物理分辨率（DPI）；文件没写就是 None
    pub dpi: Option<(u32, u32)>,
    pub megapixels: f32,
    /// 宽高比，能整除就写 16:9，否则写 1.78:1
    pub ratio: String,
    /// R / G / B 三通道直方图
    pub hist: [Vec<u32>; 3],
    /// 亮度直方图（灰度图直接用它）
    pub hist_gray: Vec<u32>,
    /// 三通道 + 亮度里的最大值，画柱子时当 100%
    pub hist_max: u32,
    /// 按格式追加的行：色彩空间 / ICC / 扫描 / 压缩 / 相机 / 曝光 …
    pub extra: Vec<crate::meta::Row>,
    /// 相机 RAW：位深是传感器原始位深（不是显影后的 8 位）
    pub is_raw: bool,
}

fn ratio_text(w: u32, h: u32) -> String {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    if w == 0 || h == 0 {
        return "—".to_string();
    }
    let g = gcd(w, h).max(1);
    let (a, b) = (w / g, h / g);
    if a <= 40 && b <= 40 {
        format!("{a}:{b}")
    } else {
        format!("{:.2}:1", f64::from(w) / f64::from(h))
    }
}

/// 只读图片头（不解码像素）整理出尺寸与位深/通道/DPI 等基础统计。
/// 直方图先留空（hist_max = 0），图片信息栏打开后由 `compute_histogram_for_path` 后台补齐。
fn stats_from_header(raw: &[u8], ext: &str) -> Option<((u32, u32), Stats)> {
    use image::{ColorType as CT, ExtendedColorType as E, ImageDecoder as _, ImageFormat as ImgFmt};
    let img_fmt = ImgFmt::from_extension(ext)?;
    let reader = image::ImageReader::with_format(std::io::Cursor::new(raw), img_fmt);
    let decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let ect = decoder.original_color_type();
    let ct = decoder.color_type();
    let (bit_depth, channels, color, has_alpha): (u8, u8, &'static str, bool) = match ect {
        E::L1 => (1, 1, "灰度", false),
        E::La1 => (1, 2, "灰度 + Alpha", true),
        E::Rgb1 => (1, 3, "RGB", false),
        E::Rgba1 => (1, 4, "RGBA", true),
        E::L2 => (2, 1, "灰度", false),
        E::La2 => (2, 2, "灰度 + Alpha", true),
        E::Rgb2 => (2, 3, "RGB", false),
        E::Rgba2 => (2, 4, "RGBA", true),
        E::L4 => (4, 1, "灰度", false),
        E::La4 => (4, 2, "灰度 + Alpha", true),
        E::Rgb4 => (4, 3, "RGB", false),
        E::Rgba4 => (4, 4, "RGBA", true),
        E::Rgb5x1 => (5, 3, "RGB", false),
        E::L8 => (8, 1, "灰度", false),
        E::La8 => (8, 2, "灰度 + Alpha", true),
        E::Rgb8 => (8, 3, "RGB", false),
        E::Rgba8 => (8, 4, "RGBA", true),
        E::A8 => (8, 1, "Alpha", true),
        E::L16 => (16, 1, "灰度", false),
        E::La16 => (16, 2, "灰度 + Alpha", true),
        E::Rgb16 => (16, 3, "RGB", false),
        E::Rgba16 => (16, 4, "RGBA", true),
        E::Rgb32F => (32, 3, "RGB（浮点）", false),
        E::Rgba32F => (32, 4, "RGBA（浮点）", true),
        _ => match ct {
            CT::L8 => (8, 1, "灰度", false),
            CT::La8 => (8, 2, "灰度 + Alpha", true),
            CT::Rgb8 => (8, 3, "RGB", false),
            CT::Rgba8 => (8, 4, "RGBA", true),
            CT::L16 => (16, 1, "灰度", false),
            CT::La16 => (16, 2, "灰度 + Alpha", true),
            CT::Rgb16 => (16, 3, "RGB", false),
            CT::Rgba16 => (16, 4, "RGBA", true),
            CT::Rgb32F => (32, 3, "RGB（浮点）", false),
            CT::Rgba32F => (32, 4, "RGBA（浮点）", true),
            _ => (8, 4, "RGBA", true),
        },
    };
    let mut extra = crate::meta::extra_rows(raw, ext);
    if is_special_ext(ext) {
        extra.extend(special_rows(raw, ext));
    }
    let stats = Stats {
        bit_depth,
        channels,
        color,
        has_alpha,
        dpi: probe_dpi(raw),
        megapixels: (w as f32 * h as f32) / 1_000_000.0,
        ratio: ratio_text(w, h),
        hist: [vec![0; HIST_BINS], vec![0; HIST_BINS], vec![0; HIST_BINS]],
        hist_gray: vec![0; HIST_BINS],
        hist_max: 0,
        extra,
        is_raw: false,
    };
    Some(((w, h), stats))
}

/// 从完整解码结果里按跨步采样统计直方图：只读约 256×256 个像素，
/// 不再对整张超大图做 thumbnail 重采样。
fn histogram_from_image(img: &image::DynamicImage) -> ([Vec<u32>; 3], Vec<u32>, u32) {
    use image::GenericImageView as _;
    let (w, h) = (img.width().max(1), img.height().max(1));
    let sx = (w / 256).max(1);
    let sy = (h / 256).max(1);
    let mut hist: [Vec<u32>; 3] = [
        vec![0; HIST_BINS],
        vec![0; HIST_BINS],
        vec![0; HIST_BINS],
    ];
    let mut hist_gray = vec![0u32; HIST_BINS];
    let mut y = 0u32;
    while y < h {
        let mut x = 0u32;
        while x < w {
            let p = img.get_pixel(x, y).0;
            let (r, g, b) = (p[0], p[1], p[2]);
            hist[0][usize::from(r) * HIST_BINS / 256] += 1;
            hist[1][usize::from(g) * HIST_BINS / 256] += 1;
            hist[2][usize::from(b) * HIST_BINS / 256] += 1;
            hist_gray[usize::from(luma(r, g, b)) * HIST_BINS / 256] += 1;
            x = x.saturating_add(sx);
        }
        y = y.saturating_add(sy);
    }
    let hist_max = hist
        .iter()
        .flatten()
        .chain(hist_gray.iter())
        .copied()
        .max()
        .unwrap_or(1)
        .max(1);
    (hist, hist_gray, hist_max)
}

/// 图片信息栏展开时，为头部统计（hist_max == 0）的超大图片在后台补齐直方图
pub fn compute_histogram_for_path(path: &Path) -> Option<([Vec<u32>; 3], Vec<u32>, u32)> {
    let ext = ext_of(path);
    let raw = std::fs::read(path).ok()?;
    let img = decode(&raw, &ext).ok()?;
    Some(histogram_from_image(&img))
}

/// 读一遍文件，拿到位深 / 通道 / 透明度 / DPI / 直方图。
/// 撑不起的文件（SVG）返回 None，界面就只显示尺寸格式体积。
pub fn stats(path: &Path) -> Option<Stats> {
    let ext = ext_of(path);
    if ext == "svg" || ext == "svgz" || ext == "eps" || ext == "ai" {
        return None;
    }
    if is_psd_ext(&ext) {
        return load_psd_with_stats(path).1;
    }
    let raw = std::fs::read(path).ok()?;
    if is_raw_ext(&ext) {
        let decoded = decode_raw(&raw).ok()?;
        return Some(stats_from_raw(&decoded.buf, &decoded.meta, probe_dpi(&raw)));
    }
    let img = decode(&raw, &ext).ok()?;
    Some(stats_from_image(&img, &raw, &ext))
}

/// 从已经解出来的 DynamicImage 算统计（位深 / 通道 / 直方图 / 格式专属行）
fn stats_from_image(img: &image::DynamicImage, raw: &[u8], ext: &str) -> Stats {
    let (w, h) = (img.width(), img.height());

    use image::ColorType as CT;
    let (mut bit_depth, mut channels, mut color, mut has_alpha) = match img.color() {
        CT::L8 => (8, 1, "灰度", false),
        CT::La8 => (8, 2, "灰度 + Alpha", true),
        CT::Rgb8 => (8, 3, "RGB", false),
        CT::Rgba8 => (8, 4, "RGBA", true),
        CT::L16 => (16, 1, "灰度", false),
        CT::La16 => (16, 2, "灰度 + Alpha", true),
        CT::Rgb16 => (16, 3, "RGB", false),
        CT::Rgba16 => (16, 4, "RGBA", true),
        CT::Rgb32F => (32, 3, "RGB（浮点）", false),
        CT::Rgba32F => (32, 4, "RGBA（浮点）", true),
        _ => (8, 4, "RGBA", true),
    };

    // 解码器统一输出 RGBA8，但 HEIC/AVIF 源文件本身可能没有透明通道、位深也可能是 10/12 位，
    // 这几种格式以容器头里的信息为准，避免信息卡误报“有透明 / 32 位”
    if is_heif_ext(ext) {
        if let Ok(md) = heif_oxide::read_metadata(raw) {
            bit_depth = md.bit_depth as u8;
            has_alpha = md.has_alpha;
            channels = if has_alpha { 4 } else { 3 };
            color = if has_alpha { "RGBA" } else { "RGB" };
        }
    } else if is_avif_ext(ext) {
        if let Ok(info) = oxideav_avif::info(raw) {
            bit_depth = info.bit_depth as u8;
            has_alpha = info.has_alpha;
            channels = if has_alpha { 4 } else { 3 };
            color = if has_alpha { "RGBA" } else { "RGB" };
        }
    }

    // 直方图按跨步采样，不逐点扫整张几千万像素的图
    let (hist, hist_gray, hist_max) = histogram_from_image(img);

    let mut extra = crate::meta::extra_rows(raw, ext);
    if is_special_ext(ext) {
        extra.extend(special_rows(raw, ext));
    }

    Stats {
        bit_depth,
        channels,
        color,
        has_alpha,
        dpi: probe_dpi(raw),
        megapixels: (w as f32 * h as f32) / 1_000_000.0,
        ratio: ratio_text(w, h),
        hist,
        hist_gray,
        hist_max,
        extra,
        is_raw: false,
    }
}

/// 新一代格式 / 工程文件的专属参数行
fn special_rows(raw: &[u8], ext: &str) -> Vec<crate::meta::Row> {
    let mut rows: Vec<crate::meta::Row> = Vec::new();
    if is_heif_ext(ext) {
        rows.push(("编码", "HEVC / H.265".to_string()));
        if let Ok(md) = heif_oxide::read_metadata(raw) {
            rows.push(("源位深", format!("{} 位", md.bit_depth)));
            if md.has_alpha {
                rows.push(("透明", "含 Alpha 通道".to_string()));
            }
            if md.color.icc_present {
                rows.push(("ICC", "内嵌色彩配置".to_string()));
            }
        }
    } else if is_avif_ext(ext) {
        rows.push(("编码", "AV1".to_string()));
        if let Ok(info) = oxideav_avif::info(raw) {
            rows.push(("源位深", format!("{} 位", info.bit_depth)));
            if info.has_alpha {
                rows.push(("透明", "含 Alpha 通道".to_string()));
            }
            if info.has_icc {
                rows.push(("ICC", "内嵌色彩配置".to_string()));
            }
        }
    } else if is_jxl_ext(ext) {
        rows.push(("编码", "JPEG XL".to_string()));
    } else if is_psd_ext(ext) {
        if let Ok(psd) = psd::Psd::from_bytes(raw) {
            let mode = match psd.color_mode() {
                psd::ColorMode::Bitmap => "位图",
                psd::ColorMode::Grayscale => "灰度",
                psd::ColorMode::Indexed => "索引色",
                psd::ColorMode::Rgb => "RGB",
                psd::ColorMode::Cmyk => "CMYK",
                psd::ColorMode::Multichannel => "多通道",
                psd::ColorMode::Duotone => "双色调",
                psd::ColorMode::Lab => "Lab",
            };
            let depth = match psd.depth() {
                psd::PsdDepth::One => 1,
                psd::PsdDepth::Eight => 8,
                psd::PsdDepth::Sixteen => 16,
                psd::PsdDepth::ThirtyTwo => 32,
            };
            rows.push(("色彩模式", format!("{mode} · {depth} 位")));
            rows.push((
                "图层",
                format!("{} 层 · 显示合成预览", psd.layers().len()),
            ));
        }
    }
    rows
}

/// 新一代格式 / 工程文件：解码一次，同时拿到图片和统计
fn load_special_pair(raw: &[u8], byte_len: u64, ext: &str) -> Result<(Loaded, Stats), String> {
    let img = decode(raw, ext)?;
    let (w, h) = (img.width(), img.height());
    let stats = stats_from_image(&img, raw, ext);
    let buf = img.to_rgba8();
    let label: &'static str = Box::leak(ext.to_ascii_uppercase().into_boxed_str());
    Ok((
        Loaded {
            image: encode_png(&buf),
            width: w,
            height: h,
            bytes: byte_len,
            format: label,
            vector: None,
            tiled: None,
        },
        stats,
    ))
}

// ---------- PSD 快速流式读取（只读合成图，跳过图层） ----------

const PSD_MAX_PREVIEW_PIXELS: u64 = 8_000_000;
const PSD_USE_THUMB_PIXELS: u64 = 500_000_000;

struct PsdHead {
    version: u16,
    channels: u16,
    width: u32,
    height: u32,
    depth: u16,
    mode: u16,
}

fn psd_format_name(meta: &PsdMeta) -> &'static str {
    if meta.head.version == 2 { "PSB" } else { "PSD" }
}

struct PsdMeta {
    head: PsdHead,
    file_len: u64,
    image_off: u64,
    compression: u16,
    dpi: Option<(u32, u32)>,
    thumbnail: Option<Vec<u8>>,
    layer_count: Option<u32>,
    palette: Option<Vec<u8>>,
}

fn psd_read_at(f: &mut std::fs::File, off: u64, buf: &mut [u8]) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom};
    f.seek(SeekFrom::Start(off))
        .map_err(|e| format!("PSD 定位失败：{e}"))?;
    f.read_exact(buf)
        .map_err(|e| format!("PSD 读取失败：{e}"))
}

/// 只解析 PSD 头部与图像资源段（缩略图 / DPI），图层与蒙版段用 seek 直接跳过，
/// 不把几百 MB / 几 GB 的图层数据读入内存。
fn parse_psd_meta(path: &Path) -> Result<PsdMeta, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).map_err(|e| format!("读取失败：{e}"))?;
    let file_len = f.metadata().map_err(|e| format!("读取失败：{e}"))?.len();
    if file_len < 26 {
        return Err("PSD 文件头不完整".to_string());
    }
    let mut h = [0u8; 26];
    psd_read_at(&mut f, 0, &mut h)?;
    if &h[0..4] != b"8BPS" {
        return Err("不是有效的 PSD 文件".to_string());
    }
    let version = u16::from_be_bytes([h[4], h[5]]);
    if version != 1 && version != 2 {
        return Err(format!("不支持的 PSD 版本：{version}"));
    }
    let channels = u16::from_be_bytes([h[12], h[13]]);
    let height = u32::from_be_bytes([h[14], h[15], h[16], h[17]]);
    let width = u32::from_be_bytes([h[18], h[19], h[20], h[21]]);
    let depth = u16::from_be_bytes([h[22], h[23]]);
    let mode = u16::from_be_bytes([h[24], h[25]]);
    if width == 0 || height == 0 || width > 300_000 || height > 300_000 {
        return Err(format!("PSD 尺寸无效：{width} × {height}"));
    }
    let head = PsdHead {
        version,
        channels,
        width,
        height,
        depth,
        mode,
    };

    let read_u32 = |f: &mut std::fs::File, at: u64| -> Result<u32, String> {
        let mut b = [0u8; 4];
        psd_read_at(f, at, &mut b)?;
        Ok(u32::from_be_bytes(b))
    };

    // 颜色模式数据段（索引色模式里含 768 色调色板）
    let mut pos = 26u64;
    let cm_len = u64::from(read_u32(&mut f, pos)?);
    pos += 4;
    let mut palette = None;
    if mode == 2 && cm_len >= 768 {
        let mut pal = vec![0u8; 768];
        psd_read_at(&mut f, pos, &mut pal)?;
        palette = Some(pal);
    }
    pos = pos
        .checked_add(cm_len)
        .filter(|&p| p <= file_len)
        .ok_or_else(|| "PSD 颜色模式段越界".to_string())?;

    // 图像资源段：只扫描资源头，找出缩略图（1036 / 1033）与分辨率（1005）
    let res_len = u64::from(read_u32(&mut f, pos)?);
    pos += 4;
    let res_end = pos.saturating_add(res_len).min(file_len);
    let mut rp = pos;
    let mut dpi = None;
    let mut thumbnail = None;
    while rp + 12 <= res_end {
        let mut sig = [0u8; 4];
        psd_read_at(&mut f, rp, &mut sig)?;
        if &sig != b"8BIM" && &sig != b"8B64" {
            break;
        }
        let mut b2 = [0u8; 2];
        psd_read_at(&mut f, rp + 4, &mut b2)?;
        let id = u16::from_be_bytes(b2);
        let mut nb = [0u8; 1];
        psd_read_at(&mut f, rp + 6, &mut nb)?;
        let name_len = u64::from(nb[0]);
        let mut q = rp + 7 + name_len;
        if (1 + name_len) % 2 == 1 {
            q += 1;
        }
        if q + 4 > res_end {
            break;
        }
        let size = u64::from(read_u32(&mut f, q)?);
        let data = q + 4;
        if data.saturating_add(size) > res_end {
            break;
        }
        if (id == 1036 || id == 1033) && size >= 28 {
            let mut th = [0u8; 28];
            psd_read_at(&mut f, data, &mut th)?;
            let fmt = u32::from_be_bytes([th[0], th[1], th[2], th[3]]);
            let csize = u64::from(u32::from_be_bytes([th[20], th[21], th[22], th[23]]));
            // 1 = JPEG 缩略图
            if fmt == 1 && csize > 0 && 28 + csize <= size && csize <= 64 * 1024 * 1024 {
                let mut jpeg = vec![0u8; csize as usize];
                psd_read_at(&mut f, data + 28, &mut jpeg)?;
                thumbnail = Some(jpeg);
            }
        } else if id == 1005 && size >= 16 {
            let mut r = [0u8; 16];
            psd_read_at(&mut f, data, &mut r)?;
            let hres = u32::from_be_bytes([r[0], r[1], r[2], r[3]]) as f64 / 65536.0;
            let hunit = u16::from_be_bytes([r[4], r[5]]);
            let vres = u32::from_be_bytes([r[8], r[9], r[10], r[11]]) as f64 / 65536.0;
            let vunit = u16::from_be_bytes([r[12], r[13]]);
            let to_dpi = |v: f64, unit: u16| -> Option<u32> {
                match unit {
                    1 if v > 0.0 => Some(v.round() as u32),
                    2 if v > 0.0 => Some((v * 2.54).round() as u32),
                    _ => None,
                }
            };
            dpi = match (to_dpi(hres, hunit), to_dpi(vres, vunit)) {
                (Some(a), Some(b)) => Some((a, b)),
                (Some(a), None) => Some((a, a)),
                (None, Some(b)) => Some((b, b)),
                _ => None,
            };
        }
        rp = data
            .saturating_add(size)
            .saturating_add(size % 2)
            .min(res_end);
    }
    pos = res_end;

    // 图层与蒙版信息段：只取图层数，然后直接跳到段尾（几 GB 的图层像素完全不读）
    let mut layer_count = None;
    if version == 1 {
        let lm_len = u64::from(read_u32(&mut f, pos)?);
        pos += 4;
        let lm_end = pos.saturating_add(lm_len).min(file_len);
        if lm_len >= 6 && pos + 6 <= file_len {
            let mut cb = [0u8; 2];
            psd_read_at(&mut f, pos + 4, &mut cb)?;
            layer_count = Some(i16::from_be_bytes(cb).unsigned_abs() as u32);
        }
        pos = lm_end;
    } else {
        let mut b8 = [0u8; 8];
        psd_read_at(&mut f, pos, &mut b8)?;
        let lm_len = u64::from_be_bytes(b8);
        pos += 8;
        let lm_end = pos.saturating_add(lm_len).min(file_len);
        if lm_len >= 10 && pos + 10 <= file_len {
            let mut cb = [0u8; 2];
            psd_read_at(&mut f, pos + 8, &mut cb)?;
            layer_count = Some(i16::from_be_bytes(cb).unsigned_abs() as u32);
        }
        pos = lm_end;
    }

    if pos + 2 > file_len {
        return Err("PSD 缺少合成图数据".to_string());
    }
    let mut cb = [0u8; 2];
    psd_read_at(&mut f, pos, &mut cb)?;
    let compression = u16::from_be_bytes(cb);
    // 确认文件大小，防止异常截断文件造成误判
    let _ = f.seek(SeekFrom::End(0));
    Ok(PsdMeta {
        head,
        file_len,
        image_off: pos,
        compression,
        dpi,
        thumbnail,
        layer_count,
        palette,
    })
}

/// PackBits（PSD RLE）解压一行
fn psd_packbits_decode(src: &[u8], dst: &mut [u8]) {
    let mut i = 0usize;
    let mut o = 0usize;
    let n = src.len();
    let m = dst.len();
    while i < n && o < m {
        let h = src[i] as i8;
        i += 1;
        if h >= 0 {
            let cnt = h as usize + 1;
            let avail = (n - i).min(cnt);
            let take = avail.min(m - o);
            if take > 0 {
                dst[o..o + take].copy_from_slice(&src[i..i + take]);
                o += take;
            }
            i = (i + cnt).min(n);
        } else if h != -128 {
            let cnt = (1i32 - i32::from(h)) as usize;
            if i >= n {
                break;
            }
            let b = src[i];
            i += 1;
            let take = cnt.min(m - o);
            if take > 0 {
                dst[o..o + take].fill(b);
                o += take;
            }
        }
    }
}

/// 流式解码 PSD 合并图。画布超过 2000 万像素时按整数步长降采样，避免超大内存分配；
/// 未采样到的行直接跳过，不会整份解压。返回 (预览像素, 是否降采样, 压缩名称)
fn psd_decode_preview(path: &Path, meta: &PsdMeta) -> Result<(image::RgbaImage, bool, &'static str), String> {
    use std::io::{Read, Seek, SeekFrom};
    let h = &meta.head;
    let (w, hh) = (h.width as usize, h.height as usize);
    let bps: usize = match h.depth {
        8 => 1,
        16 => 2,
        d => return Err(format!("暂不支持 {d} 位 PSD 合成图")),
    };
    let main_ch: usize = match h.mode {
        1 => 1, // 灰度
        2 => 1, // 索引色
        3 => 3, // RGB
        4 => 4, // CMYK
        m => return Err(format!("暂不支持该 PSD 色彩模式（{m}）")),
    };
    let channels = h.channels as usize;
    if channels < main_ch {
        return Err("PSD 通道数不足".to_string());
    }
    let need_alpha = match h.mode {
        1 | 2 => channels >= 2,
        3 => channels >= 4,
        4 => channels >= 5,
        _ => false,
    };
    let planes_needed = main_ch + usize::from(need_alpha);
    let total_px = w as u64 * hh as u64;
    let step: usize = if total_px > PSD_MAX_PREVIEW_PIXELS {
        ((total_px as f64 / PSD_MAX_PREVIEW_PIXELS as f64)
            .sqrt()
            .ceil() as usize)
            .max(2)
    } else {
        1
    };
    let dw = (w + step - 1) / step;
    let dh = (hh + step - 1) / step;
    if dw == 0 || dh == 0 || dw.saturating_mul(dh) > PSD_MAX_PREVIEW_PIXELS as usize * 4 {
        return Err("PSD 尺寸异常".to_string());
    }
    let row_bytes = w.checked_mul(bps).ok_or_else(|| "PSD 行宽溢出".to_string())?;
    if row_bytes > 512 * 1024 * 1024 {
        return Err("PSD 单行数据过大".to_string());
    }
    let plane_len = dw * dh;
    let mut planes: Vec<Vec<u8>> = (0..planes_needed)
        .map(|_| vec![0u8; plane_len])
        .collect();

    let mut f = std::fs::File::open(path).map_err(|e| format!("读取失败：{e}"))?;
    let comp = meta.compression;
    let comp_name: &'static str = match comp {
        0 => "原始",
        1 => "RLE",
        2 => "ZIP",
        3 => "ZIP + 预测",
        _ => "未知",
    };
    match comp {
        0 => {
            // 原始数据：每个通道按行连续存放
            let data_start = meta.image_off + 2;
            let mut row = vec![0u8; row_bytes];
            for ch in 0..channels {
                if ch >= planes_needed {
                    continue;
                }
                let ch_off = data_start
                    .checked_add(ch as u64 * hh as u64 * row_bytes as u64)
                    .ok_or_else(|| "PSD 数据偏移溢出".to_string())?;
                let mut row_pos = 0usize; // y % step == 0 的序号
                let mut y = 0usize;
                while y < hh {
                    psd_read_at(&mut f, ch_off + (y as u64) * row_bytes as u64, &mut row)?;
                    let dy = row_pos;
                    let dst = &mut planes[ch];
                    let mut x = 0usize;
                    let mut dx = 0usize;
                    while x < w && dx < dw {
                        dst[dy * dw + dx] = row[x * bps];
                        x += step;
                        dx += 1;
                    }
                    row_pos += 1;
                    y += step;
                }
            }
        }
        1 => {
            // RLE：先读 row byte counts 表（每通道每行 2 字节；PSB 为 4 字节）
            let cs: usize = if h.version == 1 { 2 } else { 4 };
            let total_rows = channels
                .checked_mul(hh)
                .ok_or_else(|| "PSD 行数溢出".to_string())?;
            let table_bytes = total_rows
                .checked_mul(cs)
                .ok_or_else(|| "PSD 行表溢出".to_string())?;
            if table_bytes > 256 * 1024 * 1024 {
                return Err("PSD 行表过大".to_string());
            }
            let table_off = meta.image_off + 2;
            let mut tb = vec![0u8; table_bytes];
            psd_read_at(&mut f, table_off, &mut tb)?;
            let mut counts: Vec<u32> = Vec::with_capacity(total_rows);
            if cs == 2 {
                for c in tb.chunks_exact(2) {
                    counts.push(u32::from(u16::from_be_bytes([c[0], c[1]])));
                }
            } else {
                for c in tb.chunks_exact(4) {
                    counts.push(u32::from_be_bytes([c[0], c[1], c[2], c[3]]));
                }
            }
            let data_start = table_off + table_bytes as u64;
            let mut row_pos = 0u64;
            let mut row = vec![0u8; row_bytes];
            let mut comp_row: Vec<u8> = Vec::new();
            for ch in 0..channels {
                for y in 0..hh {
                    let cnt = counts[ch * hh + y] as usize;
                    if ch < planes_needed && y % step == 0 {
                        if cnt == 0 {
                            row.fill(0);
                        } else {
                            comp_row.resize(cnt, 0);
                            let row_off = data_start
                                .checked_add(row_pos)
                                .ok_or_else(|| "PSD 数据偏移溢出".to_string())?;
                            psd_read_at(&mut f, row_off, &mut comp_row)?;
                            row.fill(0);
                            psd_packbits_decode(&comp_row, &mut row);
                        }
                        let dy = y / step;
                        let dst = &mut planes[ch];
                        let mut x = 0usize;
                        let mut dx = 0usize;
                        while x < w && dx < dw {
                            dst[dy * dw + dx] = row[x * bps];
                            x += step;
                            dx += 1;
                        }
                    }
                    row_pos += cnt as u64;
                }
            }
        }
        _ => return Err(format!("PSD 合成图使用 {comp_name} 压缩")),
    }

    // 组装 RGBA
    let mut out = vec![0u8; plane_len * 4];
    match h.mode {
        3 => {
            for i in 0..plane_len {
                out[i * 4] = planes[0][i];
                out[i * 4 + 1] = planes[1][i];
                out[i * 4 + 2] = planes[2][i];
                out[i * 4 + 3] = if need_alpha { planes[3][i] } else { 255 };
            }
        }
        1 => {
            for i in 0..plane_len {
                let g = planes[0][i];
                out[i * 4] = g;
                out[i * 4 + 1] = g;
                out[i * 4 + 2] = g;
                out[i * 4 + 3] = if need_alpha { planes[1][i] } else { 255 };
            }
        }
        4 => {
            for i in 0..plane_len {
                let c = u32::from(planes[0][i]);
                let m = u32::from(planes[1][i]);
                let y = u32::from(planes[2][i]);
                let k = u32::from(planes[3][i]);
                let inv_k = 255 - k;
                out[i * 4] = (((255 - c) * inv_k) / 255) as u8;
                out[i * 4 + 1] = (((255 - m) * inv_k) / 255) as u8;
                out[i * 4 + 2] = (((255 - y) * inv_k) / 255) as u8;
                out[i * 4 + 3] = if need_alpha { planes[4][i] } else { 255 };
            }
        }
        2 => {
            let pal = meta
                .palette
                .as_ref()
                .ok_or_else(|| "PSD 缺少索引色板".to_string())?;
            for i in 0..plane_len {
                let idx = planes[0][i] as usize;
                out[i * 4] = pal.get(idx * 3).copied().unwrap_or(0);
                out[i * 4 + 1] = pal.get(idx * 3 + 1).copied().unwrap_or(0);
                out[i * 4 + 2] = pal.get(idx * 3 + 2).copied().unwrap_or(0);
                out[i * 4 + 3] = if need_alpha { planes[1][i] } else { 255 };
            }
        }
        _ => unreachable!(),
    }
    let _ = f.seek(SeekFrom::Start(meta.image_off));
    let buf = image::RgbaImage::from_raw(dw as u32, dh as u32, out)
        .ok_or_else(|| "PSD 合成图像素尺寸不匹配".to_string())?;
    Ok((buf, step > 1, comp_name))
}

/// 大画布 PSD / PSB 的按需区域解码源：只解析文件头与合成图的行偏移表，
/// 每次只解码当前视口对应的若干行，用于分块渲染（放大到 1:1 依然保持原始像素清晰度）。
pub struct PsdSource {
    path: std::path::PathBuf,
    meta: PsdMeta,
    main_ch: usize,
    need_alpha: bool,
    bps: usize,
    row_bytes: usize,
    table_bytes: u64,
    counts: Vec<u32>,
    offsets: Vec<u64>,
}

impl PsdSource {
    pub fn open(path: &Path) -> Result<Self, String> {
        let meta = parse_psd_meta(path)?;
        Self::from_meta(path, meta)
    }

    fn from_meta(path: &Path, meta: PsdMeta) -> Result<Self, String> {
        use std::io::Read as _;
        let h = &meta.head;
        if meta.compression > 1 {
            return Err(format!("PSD 合成图使用非流式压缩（{}）", meta.compression));
        }
        let bps: usize = match h.depth {
            8 => 1,
            16 => 2,
            d => return Err(format!("暂不支持 {d} 位 PSD 合成图")),
        };
        let main_ch: usize = match h.mode {
            1 | 2 => 1,
            3 => 3,
            4 => 4,
            m => return Err(format!("暂不支持该 PSD 色彩模式（{m}）")),
        };
        let channels = h.channels as usize;
        if channels < main_ch {
            return Err("PSD 通道数不足".to_string());
        }
        let need_alpha = match h.mode {
            1 | 2 => channels >= 2,
            3 => channels >= 4,
            4 => channels >= 5,
            _ => false,
        };
        let w = h.width as usize;
        let hh = h.height as usize;
        let row_bytes = w.checked_mul(bps).ok_or_else(|| "PSD 行宽溢出".to_string())?;
        if row_bytes > 512 * 1024 * 1024 {
            return Err("PSD 单行数据过大".to_string());
        }
        let mut counts = Vec::new();
        let mut offsets = Vec::new();
        let mut table_bytes = 0u64;
        if meta.compression == 1 {
            let cs: usize = if h.version == 1 { 2 } else { 4 };
            let total_rows = channels
                .checked_mul(hh)
                .ok_or_else(|| "PSD 行数溢出".to_string())?;
            let tb = total_rows
                .checked_mul(cs)
                .ok_or_else(|| "PSD 行表溢出".to_string())?;
            if tb > 256 * 1024 * 1024 {
                return Err("PSD 行表过大".to_string());
            }
            table_bytes = tb as u64;
            let mut f = std::fs::File::open(path).map_err(|e| format!("读取失败：{e}"))?;
            use std::io::{Seek, SeekFrom};
            f.seek(SeekFrom::Start(meta.image_off + 2))
                .map_err(|e| format!("PSD 定位失败：{e}"))?;
            let mut tb_buf = vec![0u8; tb];
            f.read_exact(&mut tb_buf)
                .map_err(|e| format!("PSD 行表读取失败：{e}"))?;
            counts.reserve(total_rows);
            if cs == 2 {
                for c in tb_buf.chunks_exact(2) {
                    counts.push(u32::from(u16::from_be_bytes([c[0], c[1]])));
                }
            } else {
                for c in tb_buf.chunks_exact(4) {
                    counts.push(u32::from_be_bytes([c[0], c[1], c[2], c[3]]));
                }
            }
            offsets.reserve(total_rows + 1);
            let mut acc = 0u64;
            for cnt in &counts {
                offsets.push(acc);
                acc = acc.saturating_add(u64::from(*cnt));
            }
            offsets.push(acc);
        }
        Ok(PsdSource {
            path: path.to_path_buf(),
            meta,
            main_ch,
            need_alpha,
            bps,
            row_bytes,
            table_bytes,
            counts,
            offsets,
        })
    }

    pub fn width(&self) -> u32 {
        self.meta.head.width
    }

    pub fn height(&self) -> u32 {
        self.meta.head.height
    }

    fn planes_needed(&self) -> usize {
        self.main_ch + usize::from(self.need_alpha)
    }

    fn read_row(
        &self,
        f: &mut std::fs::File,
        ch: usize,
        y: u32,
        need_bytes: usize,
        row: &mut [u8],
        comp_row: &mut Vec<u8>,
    ) -> Result<(), String> {
        let hh = self.meta.head.height as usize;
        if self.meta.compression == 0 {
            let off = self.meta.image_off
                + 2
                + (ch as u64) * (hh as u64) * (self.row_bytes as u64)
                + (y as u64) * (self.row_bytes as u64);
            psd_read_at(f, off, &mut row[..need_bytes])
        } else {
            let idx = ch * hh + y as usize;
            row[..need_bytes].fill(0);
            let cnt = *self.counts.get(idx).unwrap_or(&0) as usize;
            if cnt == 0 {
                return Ok(());
            }
            let data_start = self.meta.image_off + 2 + self.table_bytes;
            let off = data_start + *self.offsets.get(idx).unwrap_or(&0);
            comp_row.resize(cnt, 0);
            psd_read_at(f, off, comp_row)?;
            psd_packbits_decode(comp_row, &mut row[..need_bytes]);
            Ok(())
        }
    }

    fn region_rgba(
        &self,
        rx: u32,
        ry: u32,
        rw: u32,
        rh: u32,
        out_w: u32,
        out_h: u32,
        max_samples: u32,
    ) -> Result<Vec<u8>, String> {
        use std::io::Read as _;
        let h = &self.meta.head;
        let (full_w, full_h) = (h.width, h.height);
        let rx = rx.min(full_w - 1);
        let ry = ry.min(full_h - 1);
        let rw = rw.min(full_w - rx).max(1);
        let rh = rh.min(full_h - ry).max(1);
        let ow = out_w.clamp(1, rw);
        let oh = out_h.clamp(1, rh);
        let samples = max_samples.max(1);

        // 水平采样点：每个输出列在它对应的源像素区间里取最多 samples 个点求平均
        let mut hxs: Vec<u32> = Vec::with_capacity((ow as usize) * samples as usize);
        let mut hcnt: Vec<u32> = Vec::with_capacity(ow as usize);
        let mut max_x = rx;
        for dx in 0..ow {
            let x0 = ((u64::from(dx) * u64::from(rw)) / u64::from(ow)) as u32;
            let x1 = (((u64::from(dx + 1) * u64::from(rw)) / u64::from(ow)) as u32)
                .max(x0 + 1)
                .min(rw);
            let span = x1 - x0;
            let k = span.min(samples).max(1);
            for i in 0..k {
                let off = ((2 * i + 1) * span) / (2 * k);
                let x = rx + (x0 + off).min(x1 - 1);
                hxs.push(x);
                max_x = max_x.max(x);
            }
            hcnt.push(k);
        }
        let need_bytes = ((max_x as usize + 1) * self.bps)
            .min(self.row_bytes)
            .max(self.bps);

        let planes = self.planes_needed();
        let mut out = vec![0u8; (ow as usize) * (oh as usize) * 4];
        let mut f = std::fs::File::open(&self.path).map_err(|e| format!("读取失败：{e}"))?;
        let mut row_buf = vec![0u8; need_bytes];
        let mut comp_row: Vec<u8> = Vec::new();
        let mut sums: Vec<Vec<u32>> = (0..planes).map(|_| vec![0u32; ow as usize]).collect();
        let pal = self.meta.palette.as_deref();
        let bps = self.bps;

        for dy in 0..oh {
            for s in sums.iter_mut() {
                s.fill(0);
            }
            let y0 = ((u64::from(dy) * u64::from(rh)) / u64::from(oh)) as u32;
            let y1 = (((u64::from(dy + 1) * u64::from(rh)) / u64::from(oh)) as u32)
                .max(y0 + 1)
                .min(rh);
            let span = y1 - y0;
            let ky = span.min(samples).max(1);
            for i in 0..ky {
                let off_y = ((2 * i + 1) * span) / (2 * ky);
                let yy = ry + (y0 + off_y).min(y1 - 1);
                for ch in 0..planes {
                    self.read_row(&mut f, ch, yy, need_bytes, &mut row_buf, &mut comp_row)?;
                    let acc = &mut sums[ch];
                    let mut hi = 0usize;
                    for dx in 0..ow as usize {
                        let k = hcnt[dx] as usize;
                        let mut v = 0u32;
                        for &x in &hxs[hi..hi + k] {
                            v += u32::from(row_buf[x as usize * bps]);
                        }
                        acc[dx] += v;
                        hi += k;
                    }
                }
            }
            let row_base = (dy as usize) * (ow as usize) * 4;
            for dx in 0..ow as usize {
                let n = ky * hcnt[dx];
                let avg = |ch: usize| -> u8 { (sums[ch][dx] / n).min(255) as u8 };
                let (r, g, b, a) = match h.mode {
                    3 => (
                        avg(0),
                        avg(1),
                        avg(2),
                        if self.need_alpha { avg(3) } else { 255 },
                    ),
                    1 => {
                        let g0 = avg(0);
                        (g0, g0, g0, if self.need_alpha { avg(1) } else { 255 })
                    }
                    4 => {
                        let c = u32::from(avg(0));
                        let m = u32::from(avg(1));
                        let yv = u32::from(avg(2));
                        let k = u32::from(avg(3));
                        let inv_k = 255 - k;
                        (
                            (((255 - c) * inv_k) / 255) as u8,
                            (((255 - m) * inv_k) / 255) as u8,
                            (((255 - yv) * inv_k) / 255) as u8,
                            if self.need_alpha { avg(4) } else { 255 },
                        )
                    }
                    2 => {
                        let idx = avg(0) as usize;
                        let p = pal.unwrap_or(&[]);
                        (
                            p.get(idx * 3).copied().unwrap_or(0),
                            p.get(idx * 3 + 1).copied().unwrap_or(0),
                            p.get(idx * 3 + 2).copied().unwrap_or(0),
                            if self.need_alpha { avg(1) } else { 255 },
                        )
                    }
                    _ => (0, 0, 0, 255),
                };
                let d = row_base + dx * 4;
                out[d] = r;
                out[d + 1] = g;
                out[d + 2] = b;
                out[d + 3] = a;
            }
        }
        Ok(out)
    }

    /// 生成整图低清概览（RGBA），仅采样少量行列，不展开整图
    pub fn overview_rgba(&self, max_side: u32) -> Result<(Vec<u8>, u32, u32), String> {
        let w = self.width();
        let h = self.height();
        let max_side = max_side.max(64);
        let scale = if w.max(h) > max_side {
            max_side as f32 / w.max(h) as f32
        } else {
            1.0
        };
        let ow = ((w as f32 * scale).round() as u32).clamp(1, w);
        let oh = ((h as f32 * scale).round() as u32).clamp(1, h);
        let rgba = self.region_rgba(0, 0, w, h, ow, oh, 2)?;
        Ok((rgba, ow, oh))
    }

    /// 分块渲染：按原图坐标解码矩形并缩放到输出尺寸，返回 RGBA
    pub fn region_rgba_for_tile(
        &self,
        rx: u32,
        ry: u32,
        rw: u32,
        rh: u32,
        out_w: u32,
        out_h: u32,
    ) -> Result<Vec<u8>, String> {
        self.region_rgba(rx, ry, rw, rh, out_w, out_h, 2)
    }
}

fn psd_stats(meta: &PsdMeta, preview: &image::RgbaImage, note: Option<&str>) -> Stats {
    let h = &meta.head;
    let main_ch = match h.mode {
        1 | 2 => 1,
        3 => 3,
        4 => 4,
        _ => 3,
    };
    let need_alpha = h.channels as usize > main_ch;
    let (color, mode_name): (&'static str, &'static str) = match h.mode {
        1 => (if need_alpha { "灰度 + Alpha" } else { "灰度" }, "灰度"),
        2 => (if need_alpha { "索引色 + Alpha" } else { "索引色" }, "索引色"),
        3 => (if need_alpha { "RGBA" } else { "RGB" }, "RGB"),
        4 => (if need_alpha { "CMYK + Alpha" } else { "CMYK" }, "CMYK"),
        _ => ("多通道", "多通道"),
    };
    // 直方图只看缩略预览
    let small = image::imageops::thumbnail(preview, 256, 256);
    let mut hist: [Vec<u32>; 3] = [
        vec![0; HIST_BINS],
        vec![0; HIST_BINS],
        vec![0; HIST_BINS],
    ];
    let mut hist_gray = vec![0u32; HIST_BINS];
    for p in small.pixels() {
        let [r, g, b, _] = p.0;
        hist[0][usize::from(r) * HIST_BINS / 256] += 1;
        hist[1][usize::from(g) * HIST_BINS / 256] += 1;
        hist[2][usize::from(b) * HIST_BINS / 256] += 1;
        hist_gray[usize::from(luma(r, g, b)) * HIST_BINS / 256] += 1;
    }
    let hist_max = hist
        .iter()
        .flatten()
        .chain(hist_gray.iter())
        .copied()
        .max()
        .unwrap_or(1)
        .max(1);
    let bit_depth = match h.depth {
        1 => 1,
        8 => 8,
        16 => 16,
        32 => 32,
        d => d as u8,
    };
    let mut extra: Vec<crate::meta::Row> = Vec::new();
    extra.push(("工程格式", format!("{} · 版本 {}", psd_format_name(meta), h.version)));
    extra.push(("色彩模式", format!("{mode_name} · {bit_depth} 位")));
    match meta.layer_count {
        Some(n) => extra.push(("图层", format!("{n} 层 · 显示合成预览"))),
        None => extra.push(("图层", "已跳过图层解析 · 显示合成预览".to_string())),
    }
    let comp_name = match meta.compression {
        0 => "原始",
        1 => "RLE",
        2 => "ZIP",
        3 => "ZIP + 预测",
        _ => "未知",
    };
    extra.push(("合成图压缩", comp_name.to_string()));
    if let Some(n) = note {
        extra.push(("预览", n.to_string()));
    }
    Stats {
        bit_depth,
        channels: h.channels.min(255) as u8,
        color,
        has_alpha: need_alpha,
        dpi: meta.dpi,
        megapixels: (h.width as f32 * h.height as f32) / 1_000_000.0,
        ratio: ratio_text(h.width, h.height),
        hist,
        hist_gray,
        hist_max,
        extra,
        is_raw: false,
    }
}

fn psd_thumb_loaded(
    meta: &PsdMeta,
    jpeg: &[u8],
    note: &str,
) -> (Result<Loaded, String>, Option<Stats>, Option<Anim>) {
    match image::load_from_memory(jpeg) {
        Ok(img) => {
            let buf = img.to_rgba8();
            let stats = psd_stats(meta, &buf, Some(note));
            let image = encode_png(&buf);
            (
                Ok(Loaded {
                    image,
                    width: meta.head.width,
                    height: meta.head.height,
                    bytes: meta.file_len,
                    format: psd_format_name(meta),
                    vector: None,
                    tiled: None,
                }),
                Some(stats),
                None,
            )
        }
        Err(e) => (Err(format!("PSD 缩略图解码失败：{e}")), None, None),
    }
}

/// 大画布 PSD / PSB（>8MP，且合成图为原始或 RLE 压缩）接入分块渲染：
/// 打开时只采样生成低清概览，放大后按视口区域流式解码原始行，避免把上亿像素的整图放大显示。
fn try_load_psd_tiled_with_stats(
    path: &Path,
) -> Option<(Result<Loaded, String>, Option<Stats>, Option<Anim>)> {
    let psd = match PsdSource::open(path) {
        Ok(p) => p,
        Err(_) => return None,
    };
    let meta = match parse_psd_meta(path) {
        Ok(m) => m,
        Err(_) => return None,
    };
    let total_px = meta.head.width as u64 * meta.head.height as u64;
    if total_px <= PSD_MAX_PREVIEW_PIXELS {
        return None;
    }
    if meta.compression > 1 {
        return None;
    }
    let (rgba, ow, oh) = psd.overview_rgba(2560).ok()?;
    let stats_buf = image::RgbaImage::from_raw(ow, oh, rgba.clone())?;
    let mut bgra = rgba;
    for p in bgra.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    let overview_img = crate::tiled::make_render_image(bgra.clone(), ow, oh);
    let src = Arc::new(crate::tiled::TiledSource {
        id: crate::tiled::next_source_id(),
        path: path.to_path_buf(),
        w: psd.width(),
        h: psd.height(),
        is_png: false,
        overview_bgra: bgra,
        overview_w: ow,
        overview_h: oh,
        overview_img,
        psd: Some(Arc::new(psd)),
        tiff: None,
    });
    let stats = psd_stats(
        &meta,
        &stats_buf,
        Some("大图分块按需解码 · 仅保留当前视口像素"),
    );
    let placeholder = encode_png(&image::RgbaImage::from_pixel(
        1,
        1,
        image::Rgba([0, 0, 0, 0]),
    ));
    Some((
        Ok(Loaded {
            image: placeholder,
            width: meta.head.width,
            height: meta.head.height,
            bytes: meta.file_len,
            format: psd_format_name(&meta),
            vector: None,
            tiled: Some(src),
        }),
        Some(stats),
        None,
    ))
}

/// PSD 专用加载：先按流式合成图解码（可降采样），失败或画布过大时退回内嵌 JPEG 缩略图，
/// 全程不读图层像素、不把整个文件读进内存。
pub fn load_psd_with_stats(path: &Path) -> (Result<Loaded, String>, Option<Stats>, Option<Anim>) {
    if let Some(res) = try_load_psd_tiled_with_stats(path) {
        return res;
    }
    let meta = match parse_psd_meta(path) {
        Ok(m) => m,
        Err(e) => return (Err(e), None, None),
    };
    let total_px = meta.head.width as u64 * meta.head.height as u64;
    // 超大画布（>5 亿像素）直接使用内嵌缩略图，避免解压数 GB 数据
    if total_px > PSD_USE_THUMB_PIXELS {
        if let Some(jpeg) = meta.thumbnail.as_ref() {
            return psd_thumb_loaded(&meta, jpeg, "内嵌缩略图 · 超大画布快速预览");
        }
    }
    match psd_decode_preview(path, &meta) {
        Ok((buf, downsampled, comp_name)) => {
            let stats = psd_stats(&meta, &buf, None);
            let mut stats = stats;
            if downsampled {
                stats.extra.push((
                    "预览",
                    "大画布按步长采样预览（保持原始尺寸信息）".to_string(),
                ));
            }
            stats.extra.push(("读取", format!("流式解码 · {comp_name}")));
            let image = encode_png(&buf);
            (
                Ok(Loaded {
                    image,
                    width: meta.head.width,
                    height: meta.head.height,
                    bytes: meta.file_len,
                    format: psd_format_name(&meta),
                    vector: None,
                    tiled: None,
                }),
                Some(stats),
                None,
            )
        }
        Err(e) => {
            if let Some(jpeg) = meta.thumbnail.as_ref() {
                return psd_thumb_loaded(&meta, jpeg, "内嵌缩略图 · 快速预览");
            }
            // 小文件使用 psd crate 兜底（如 ZIP 压缩合成图）
            if meta.file_len <= 160 * 1024 * 1024 && meta.compression >= 2 {
                if let Ok(raw) = std::fs::read(path) {
                    if let Ok(psd) = psd::Psd::from_bytes(&raw) {
                        let (w, h) = (psd.width(), psd.height());
                        let data = psd.rgba();
                        if let Some(buf) = image::RgbaImage::from_raw(w, h, data) {
                            let stats = psd_stats(&meta, &buf, None);
                            let image = encode_png(&buf);
                            return (
                                Ok(Loaded {
                                    image,
                                    width: w,
                                    height: h,
                                    bytes: meta.file_len,
                                    format: psd_format_name(&meta),
                                    vector: None,
                                    tiled: None,
                                }),
                                Some(stats),
                                None,
                            );
                        }
                    }
                }
            }
            (Err(format!("PSD 打开失败：{e}")), None, None)
        }
    }
}

// ---------- 相机 RAW（flashraw 显影） ----------

struct RawDecoded {
    buf: image::RgbaImage,
    meta: flashraw::RawMetadata,
}

/// RAW → 显影后的 8 位 sRGB RGBA（方向已由 flashraw 按 EXIF Orientation 应用）
fn decode_raw(raw: &[u8]) -> Result<RawDecoded, String> {
    let file = flashraw::FlashRaw::open(raw).map_err(|e| format!("RAW 解析失败：{e}"))?;
    let meta = file.metadata().clone();
    let frame = file
        .decode(flashraw::DecodeOptions::new(flashraw::OutputFormat::Rgba8))
        .map_err(|e| format!("RAW 解码失败：{e}"))?;
    let (w, h) = (frame.width(), frame.height());
    let data = frame
        .as_u8()
        .ok_or_else(|| "RAW 解码输出格式异常".to_string())?
        .to_vec();
    let buf = image::RgbaImage::from_raw(w, h, data)
        .ok_or_else(|| "RAW 解码尺寸不匹配".to_string())?;
    Ok(RawDecoded { buf, meta })
}

fn raw_rows(meta: &flashraw::RawMetadata) -> Vec<crate::meta::Row> {
    let mut rows: Vec<crate::meta::Row> = Vec::new();
    let make = meta.make.trim();
    let model = meta.model.trim();
    // 很多相机 model 里已经带了品牌名（Canon EOS 5D Mark III），别写成 Canon Canon …
    let cam = if make.is_empty() {
        model.to_string()
    } else if model.to_lowercase().starts_with(&make.to_lowercase()) {
        model.to_string()
    } else {
        format!("{make} {model}").trim().to_string()
    };
    if !cam.is_empty() {
        rows.push(("相机", cam));
    }
    if let Some(lens) = meta.lens.model.as_ref().filter(|s| !s.trim().is_empty()) {
        rows.push(("镜头", lens.clone()));
    }
    let e = &meta.exposure;
    if let Some(fl) = e.focal_length {
        rows.push(("焦距", format!("{fl:.0} mm")));
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(t) = e.exposure_time {
        if t > 0.0 {
            if t >= 1.0 {
                parts.push(format!("{t:.1}s"));
            } else {
                parts.push(format!("1/{}s", (1.0 / t).round().max(1.0) as u32));
            }
        }
    }
    if let Some(f) = e.f_number {
        parts.push(format!("f/{f:.1}"));
    }
    if let Some(iso) = e.iso {
        parts.push(format!("ISO {iso}"));
    }
    if !parts.is_empty() {
        rows.push(("曝光", parts.join(" · ")));
    }
    if let Some(t) = meta.capture_time.as_ref() {
        let s: String = t
            .replace('T', " ")
            .chars()
            .take(16)
            .collect::<String>()
            .trim()
            .to_string();
        if !s.is_empty() {
            rows.push(("拍摄", s));
        }
    }
    if let Some(c) = &meta.compression {
        let name = match c.name() {
            "uncompressed" => "无压缩",
            "lossless-jpeg" => "无损 JPEG",
            "lossy-jpeg" => "有损 JPEG",
            "deflate" => "Deflate",
            "jpeg-xl" => "JPEG XL",
            "canon-crw" => "Canon CRW",
            "nikon-huffman" => "Nikon Huffman",
            "nikon-he" => "Nikon HE",
            "sony-arw1" => "Sony ARW 1",
            "sony-arw2" => "Sony ARW 2",
            "sony-lossless" => "Sony 无损",
            "panasonic-v4" => "Panasonic V4",
            "panasonic-v5" => "Panasonic V5",
            other => other,
        };
        rows.push(("压缩", name.to_string()));
    }
    rows
}

fn stats_from_raw(
    buf: &image::RgbaImage,
    meta: &flashraw::RawMetadata,
    dpi: Option<(u32, u32)>,
) -> Stats {
    let (w, h) = (buf.width(), buf.height());
    let small = image::imageops::thumbnail(buf, 256, 256);
    let mut hist: [Vec<u32>; 3] = [vec![0; HIST_BINS], vec![0; HIST_BINS], vec![0; HIST_BINS]];
    let mut hist_gray = vec![0u32; HIST_BINS];
    for p in small.pixels() {
        let [r, g, b, _] = p.0;
        hist[0][usize::from(r) * HIST_BINS / 256] += 1;
        hist[1][usize::from(g) * HIST_BINS / 256] += 1;
        hist[2][usize::from(b) * HIST_BINS / 256] += 1;
        hist_gray[usize::from(luma(r, g, b)) * HIST_BINS / 256] += 1;
    }
    let hist_max = hist
        .iter()
        .flatten()
        .chain(hist_gray.iter())
        .copied()
        .max()
        .unwrap_or(1)
        .max(1);
    Stats {
        bit_depth: meta.bits_per_sample.max(1),
        channels: 3,
        color: "RGB（RAW 显影）",
        has_alpha: false,
        dpi,
        megapixels: (w as f32 * h as f32) / 1_000_000.0,
        ratio: ratio_text(w, h),
        hist,
        hist_gray,
        hist_max,
        extra: raw_rows(meta),
        is_raw: true,
    }
}

fn load_raw_pair(raw: &[u8], byte_len: u64, ext: &str) -> Result<(Loaded, Stats), String> {
    let decoded = decode_raw(raw)?;
    let (w, h) = (decoded.buf.width(), decoded.buf.height());
    let stats = stats_from_raw(&decoded.buf, &decoded.meta, probe_dpi(raw));
    let image = encode_png(&decoded.buf);
    let label: &'static str = Box::leak(ext.to_ascii_uppercase().into_boxed_str());
    Ok((
        Loaded {
            image,
            width: w,
            height: h,
            bytes: byte_len,
            format: label,
            vector: None,
            tiled: None,
        },
        stats,
    ))
}

// ---------- SVG（resvg 矢量光栅化） ----------

/// 系统字体库只扫一次
fn svg_fonts() -> Arc<resvg::usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone()
}

/// 把 SVG 光栅化成高分辨率 RGBA（最长边 3840px，总像素不超过 2400 万），
/// 返回 (像素, 矢量固有宽, 矢量固有高)。固有尺寸用于信息卡显示与适应窗口计算，
/// 像素分辨率远高于显示尺寸，放大后仍然清晰。
fn svg_tree(raw: &[u8], path: &Path) -> Result<resvg::usvg::Tree, String> {
    let mut opt = resvg::usvg::Options::default();
    opt.fontdb = svg_fonts();
    opt.resources_dir = path.parent().map(|p| p.to_path_buf());
    // SVGZ：gzip 压缩的 SVG，先解压再交给 usvg
    if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        use std::io::Read;
        let mut text = Vec::new();
        flate2::read::GzDecoder::new(raw)
            .read_to_end(&mut text)
            .map_err(|e| format!("SVGZ 解压失败：{e}"))?;
        return resvg::usvg::Tree::from_data(&text, &opt)
            .map_err(|e| format!("SVG 解析失败：{e}"));
    }
    resvg::usvg::Tree::from_data(raw, &opt).map_err(|e| format!("SVG 解析失败：{e}"))
}

/// tiny-skia 像素（预乘 alpha）→ 非预乘 RGBA
fn unpremultiply_pixmap(pixmap: &resvg::tiny_skia::Pixmap) -> Vec<u8> {
    let data = pixmap.data();
    let mut out = Vec::with_capacity(data.len());
    for p in data.chunks_exact(4) {
        let a = p[3];
        if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            out.extend_from_slice(p);
        } else {
            let un = |c: u8| -> u8 {
                (((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255)) as u8
            };
            out.extend_from_slice(&[un(p[0]), un(p[1]), un(p[2]), a]);
        }
    }
    out
}

/// 把已经解析好的 SVG 树整页光栅化到指定像素尺寸
fn render_svg_tree(tree: &resvg::usvg::Tree, pw: u32, ph: u32) -> Result<image::RgbaImage, String> {
    let size = tree.size();
    let (lw, lh) = (size.width(), size.height());
    if lw <= 0.0 || lh <= 0.0 {
        return Err("SVG 尺寸无效".to_string());
    }
    let sx = pw as f32 / lw;
    let sy = ph as f32 / lh;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(pw, ph)
        .ok_or_else(|| "SVG 光栅化失败：内存不足".to_string())?;
    resvg::render(
        tree,
        resvg::tiny_skia::Transform::from_row(sx, 0.0, 0.0, sy, 0.0, 0.0),
        &mut pixmap.as_mut(),
    );
    let out = unpremultiply_pixmap(&pixmap);
    image::RgbaImage::from_raw(pw, ph, out)
        .ok_or_else(|| "SVG 光栅化失败：像素尺寸不匹配".to_string())
}

/// 把 SVG 光栅化成高分辨率 RGBA（最长边 3840px，总像素不超过 2400 万），
/// 返回 (像素, 矢量固有宽, 矢量固有高)。固有尺寸用于信息卡显示与适应窗口计算，
/// 像素分辨率远高于显示尺寸，放大后仍然清晰。
fn render_svg(raw: &[u8], path: &Path) -> Result<(image::RgbaImage, u32, u32), String> {
    let tree = svg_tree(raw, path)?;
    let size = tree.size();
    let (lw, lh) = (size.width(), size.height());
    if lw <= 0.0 || lh <= 0.0 {
        return Err("SVG 尺寸无效".to_string());
    }
    let scale = (3840.0 / lw.max(lh))
        .min((24_000_000.0f32 / (lw * lh)).sqrt())
        .max(0.01);
    let pw = ((lw * scale).round() as u32).max(1);
    let ph = ((lh * scale).round() as u32).max(1);
    let buf = render_svg_tree(&tree, pw, ph)?;
    Ok((buf, lw.round().max(1.0) as u32, lh.round().max(1.0) as u32))
}

fn svg_loaded(raw: &[u8], byte_len: u64, path: &Path) -> Result<Loaded, String> {
    let tree = svg_tree(raw, path)?;
    let size = tree.size();
    let (lw, lh) = (size.width(), size.height());
    if lw <= 0.0 || lh <= 0.0 {
        return Err("SVG 尺寸无效".to_string());
    }
    let scale = (3840.0 / lw.max(lh))
        .min((24_000_000.0f32 / (lw * lh)).sqrt())
        .max(0.01);
    let pw = ((lw * scale).round() as u32).max(1);
    let ph = ((lh * scale).round() as u32).max(1);
    let buf = render_svg_tree(&tree, pw, ph)?;
    let lw = lw.round().max(1.0) as u32;
    let lh = lh.round().max(1.0) as u32;
    let fmt = if ext_of(path) == "svgz" { "SVGZ" } else { "SVG" };
    let vector = Arc::new(VectorSource {
        backend: VectorBackend::Svg(Arc::new(tree)),
        w: lw as f32,
        h: lh as f32,
        base_px: (pw, ph),
    });
    Ok(Loaded {
        image: encode_png(&buf),
        width: lw,
        height: lh,
        bytes: byte_len,
        format: fmt,
        vector: Some(vector),
        tiled: None,
    })
}

// ---------- EMF（Windows 增强型图元文件，GDI+ 矢量渲染） ----------

fn emf_loaded(path: &Path, byte_len: u64) -> Result<Loaded, String> {
    let doc = Arc::new(EmfDoc::open(path)?);
    let (lw, lh) = doc.logical_size();
    let scale = (2400.0 / lw.max(lh) as f32)
        .min((16_000_000.0f32 / (lw as f32 * lh as f32)).sqrt())
        .max(0.01);
    let pw = ((lw as f32 * scale).round() as u32).max(1);
    let ph = ((lh as f32 * scale).round() as u32).max(1);
    let buf = doc.render_frac(0.0, 0.0, 1.0, 1.0, pw, ph)?;
    let vector = Arc::new(VectorSource {
        backend: VectorBackend::Emf(doc),
        w: lw as f32,
        h: lh as f32,
        base_px: (pw, ph),
    });
    Ok(Loaded {
        image: encode_png(&buf),
        width: lw,
        height: lh,
        bytes: byte_len,
        format: "EMF",
        vector: Some(vector),
        tiled: None,
    })
}

// ---------- EPS / PostScript-based AI（纯 Rust stet 解释器光栅化） ----------

/// 从 EPS / AI 头部读 BoundingBox（pt），拿不到返回 None
fn ps_bounding_box(raw: &[u8]) -> Option<(f32, f32)> {
    let head = &raw[..raw.len().min(65536)];
    let text = String::from_utf8_lossy(head);
    let mut fallback = None;
    for line in text.lines() {
        let line = line.trim();
        let rest = if let Some(r) = line.strip_prefix("%%HiResBoundingBox:") {
            r
        } else if let Some(r) = line.strip_prefix("%%BoundingBox:") {
            r
        } else {
            continue;
        };
        let nums: Vec<f32> = rest
            .split_whitespace()
            .filter_map(|t| t.parse::<f32>().ok())
            .collect();
        if nums.len() >= 4 {
            let w = (nums[2] - nums[0]).abs();
            let h = (nums[3] - nums[1]).abs();
            if w > 0.5 && h > 0.5 {
                // HiRes 优先
                if line.starts_with("%%HiRes") {
                    return Some((w, h));
                }
                if fallback.is_none() {
                    fallback = Some((w, h));
                }
            }
        }
    }
    fallback
}

/// 给 EPS / 传统 PostScript AI 补 EPSF 头与 showpage，返回 stet 可执行字节
fn ps_prepare_bytes(raw: &[u8]) -> Vec<u8> {
    let has_showpage = raw
        .windows(8)
        .any(|w| w.eq_ignore_ascii_case(b"showpage"));
    let bbox = ps_bounding_box(raw);
    // 传统 AI 的头通常是 `%!PS-Adobe-3.0` 而没有 EPSF 标记；
    // 只要带 BoundingBox 就补成 EPSF 头，让 stet 按画板尺寸而不是整张 Letter 纸裁切
    let first_end = raw
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .unwrap_or(raw.len());
    let first = &raw[..first_end];
    let has_epsf = first.windows(4).any(|w| w == b"EPSF");
    let is_adobe = first.windows(8).any(|w| w == b"PS-Adobe");
    let mut data = Vec::with_capacity(raw.len() + 24);
    if !has_epsf && bbox.is_some() && is_adobe {
        data.extend_from_slice(first);
        data.extend_from_slice(b" EPSF-3.0");
        data.extend_from_slice(&raw[first_end..]);
    } else {
        data.extend_from_slice(raw);
    }
    if !has_showpage {
        // 有些 EPS 只画不调用 showpage，stet 会丢弃未提交的页面
        data.extend_from_slice(b"\nshowpage\n");
    }
    data
}

/// 建立一次显示列表（72 DPI 设备空间），之后任意缩放都按区域矢量重绘
fn eps_doc_from_raw(raw: &[u8], ext: &str) -> Result<EpsDoc, String> {
    let data = ps_prepare_bytes(raw);
    let mut interp = stet::Interpreter::builder()
        .safer()
        .suppress_output()
        .build();
    let pages = interp
        .render_to_display_list(&data, 72.0)
        .map_err(|e| format!("{} 解析失败：{e}", ext.to_ascii_uppercase()))?;
    let page = pages
        .into_iter()
        .next()
        .ok_or_else(|| format!("{} 没有可显示的页面", ext.to_ascii_uppercase()))?;
    if page.width == 0 || page.height == 0 {
        return Err(format!("{} 页面尺寸无效", ext.to_ascii_uppercase()));
    }
    let prepared = stet::prepare_display_list(&page.display_list);
    Ok(EpsDoc {
        list: page.display_list,
        prepared,
        page_w: page.width as f32,
        page_h: page.height as f32,
        dpi: page.dpi,
    })
}

/// 初始整页预览的像素尺寸（长边尽量 >= 1800px、至少 300 DPI，限制在约 16MP 内）
fn eps_preview_size(doc: &EpsDoc) -> (u32, u32) {
    let bw = doc.page_w;
    let bh = doc.page_h;
    let max_dim = bw.max(bh).max(1.0);
    let want_dpi = (1800.0 * 72.0 / max_dim).max(300.0);
    let cap_dpi = ((16_000_000.0f64 * 72.0 * 72.0) / (f64::from(bw) * f64::from(bh)).max(1.0))
        .sqrt() as f32;
    let dpi = want_dpi.min(cap_dpi).clamp(72.0, 1200.0);
    let pw = ((bw * dpi / 72.0).round() as u32).max(1);
    let ph = ((bh * dpi / 72.0).round() as u32).max(1);
    (pw, ph)
}

/// 用 stet 把 EPS / 传统 PostScript AI 渲染成 RGBA 像素。
/// 目标分辨率：长边尽量 >= 1800px、至少 300 DPI，同时限制在约 16MP 以内。
fn postscript_rgba(raw: &[u8], ext: &str) -> Result<image::RgbaImage, String> {
    let doc = eps_doc_from_raw(raw, ext)?;
    let (pw, ph) = eps_preview_size(&doc);
    doc.render_frac(0.0, 0.0, 1.0, 1.0, pw, ph)
}

fn postscript_loaded(raw: &[u8], byte_len: u64, ext: &str) -> Result<Loaded, String> {
    let doc = eps_doc_from_raw(raw, ext)?;
    let (pw, ph) = eps_preview_size(&doc);
    let buf = doc.render_frac(0.0, 0.0, 1.0, 1.0, pw, ph)?;
    let label = if ext == "ai" { "AI" } else { "EPS" };
    let vector = Arc::new(VectorSource {
        backend: VectorBackend::Eps(Arc::new(doc)),
        w: pw as f32,
        h: ph as f32,
        base_px: (pw, ph),
    });
    Ok(Loaded {
        image: encode_png(&buf),
        width: pw,
        height: ph,
        bytes: byte_len,
        format: label,
        vector: Some(vector),
        tiled: None,
    })
}

/// 从文件头里抠 DPI：PNG 的 pHYs、JPEG 的 JFIF / EXIF、TIFF 的 IFD0。
fn probe_dpi(raw: &[u8]) -> Option<(u32, u32)> {
    // PNG：signature 之后是一串 chunk，找 pHYs（每米像素数 + 单位）
    if raw.len() > 33 && raw[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        let mut i = 8;
        while i + 8 <= raw.len() {
            let len = u32::from_be_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]) as usize;
            let kind = &raw[i + 4..i + 8];
            if kind == b"pHYs" && i + 8 + 9 <= raw.len() {
                let ppm_x = u32::from_be_bytes([raw[i + 8], raw[i + 9], raw[i + 10], raw[i + 11]]);
                let ppm_y = u32::from_be_bytes([raw[i + 12], raw[i + 13], raw[i + 14], raw[i + 15]]);
                let unit = raw[i + 16];
                if unit == 1 && ppm_x > 0 && ppm_y > 0 {
                    let dx = (f64::from(ppm_x) * 0.0254).round() as u32;
                    let dy = (f64::from(ppm_y) * 0.0254).round() as u32;
                    return Some((dx, dy));
                }
                return None;
            }
            i += 8 + len + 4;
        }
        return None;
    }

    // JPEG：走 marker，JFIF 里有单位 + 密度；没有就看 EXIF 的 XResolution
    if raw.len() > 4 && raw[0] == 0xFF && raw[1] == 0xD8 {
        let mut i = 2usize;
        while i + 4 <= raw.len() {
            if raw[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = raw[i + 1];
            if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                i += 2;
                continue;
            }
            if marker == 0xDA || marker == 0xD9 {
                break;
            }
            let len = usize::from(u16::from_be_bytes([raw[i + 2], raw[i + 3]]));
            if len < 2 || i + 2 + len > raw.len() {
                break;
            }
            let seg = &raw[i + 4..i + 2 + len];
            if marker == 0xE0 && seg.len() >= 12 && seg.starts_with(b"JFIF\0") {
                let unit = seg[7];
                let dx = u32::from(u16::from_be_bytes([seg[8], seg[9]]));
                let dy = u32::from(u16::from_be_bytes([seg[10], seg[11]]));
                return match unit {
                    1 => Some((dx, dy)),
                    2 => Some((
                        (f64::from(dx) * 2.54).round() as u32,
                        (f64::from(dy) * 2.54).round() as u32,
                    )),
                    _ => None,
                };
            }
            if marker == 0xE1 && seg.len() > 14 && seg.starts_with(b"Exif\0\0") {
                if let Some(d) = dpi_from_tiff(&seg[6..]) {
                    return Some(d);
                }
            }
            i += 2 + len;
        }
        return None;
    }

    // TIFF：文件本身就是 IFD，直接解析
    if raw.len() > 8 && (&raw[..4] == b"II*\0" || &raw[..4] == b"MM\0*") {
        return dpi_from_tiff(raw);
    }
    None
}

/// TIFF/EXIF 里的 XResolution / YResolution / ResolutionUnit（2=英寸 3=厘米）
fn dpi_from_tiff(t: &[u8]) -> Option<(u32, u32)> {
    if t.len() < 8 {
        return None;
    }
    let le = &t[..2] == b"II";
    let u16at = |o: usize| -> u16 {
        if le {
            u16::from_le_bytes([t[o], t[o + 1]])
        } else {
            u16::from_be_bytes([t[o], t[o + 1]])
        }
    };
    let u32at = |o: usize| -> u32 {
        if le {
            u32::from_le_bytes([t[o], t[o + 1], t[o + 2], t[o + 3]])
        } else {
            u32::from_be_bytes([t[o], t[o + 1], t[o + 2], t[o + 3]])
        }
    };
    let ifd = u32at(4) as usize;
    if ifd + 2 > t.len() {
        return None;
    }
    let count = u16at(ifd) as usize;
    let mut x: Option<u32> = None;
    let mut y: Option<u32> = None;
    let mut unit: u16 = 2;
    for k in 0..count {
        let e = ifd + 2 + k * 12;
        if e + 12 > t.len() {
            break;
        }
        let tag = u16at(e);
        let kind = u16at(e + 2);
        let n = u32at(e + 4) as usize;
        let val_off = e + 8;
        if kind == 5 && n == 1 && val_off + 8 <= t.len() {
            let off = u32at(val_off) as usize;
            if off + 8 <= t.len() {
                let num = u32at(off);
                let den = u32at(off + 4).max(1);
                let v = ((f64::from(num) / f64::from(den)).round() as u32).max(1);
                match tag {
                    0x011A => x = Some(v),
                    0x011B => y = Some(v),
                    _ => {}
                }
            }
        } else if kind == 3 && n == 1 && val_off + 2 <= t.len() {
            if tag == 0x0128 {
                unit = u16at(val_off);
            }
        }
    }
    let mut dx = x?;
    let mut dy = y.unwrap_or(dx);
    // ResolutionUnit=1 表示只给了像素纵横比、没有物理单位；这里别把它当 DPI
    if unit == 1 {
        return None;
    }
    if unit == 3 {
        dx = (f64::from(dx) * 2.54).round() as u32;
        dy = (f64::from(dy) * 2.54).round() as u32;
    }
    // 10 DPI 以下基本是「1/1 占位」或写坏了，显示出来只会误导
    if dx < 10 || dy < 10 {
        return None;
    }
    Some((dx, dy))
}

// ---------- 旋转 + 通道分离 ----------

/// 按「旋转角度 + 色彩通道」生成一张新图，返回 PNG 字节（前台再包成 `Image`）。
/// 纯计算、不碰 UI 类型，所以可以直接丢到后台线程跑。
/// 角度传 0 且通道是全彩时，调用方应该直接用原图，别走这里。
pub fn transform_png(path: &Path, rot: u16, ch: Channel) -> Result<Vec<u8>, String> {
    let ext = ext_of(path);
    // RAW 先完整显影；SVG 先光栅化；PSD 走流式预览（不读图层、不整份读盘）；
    // 它们输出的都已经在 sRGB 里，不再套容器 ICC
    let (mut buf, managed, raw_opt) = if is_raw_ext(&ext) || ext == "svg" || is_psd_ext(&ext) {
        let buf = if is_raw_ext(&ext) {
            let raw = std::fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
            decode_raw(&raw)?.buf
        } else if ext == "svg" {
            let raw = std::fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
            render_svg(&raw, path)?.0
        } else {
            psd_preview_rgba(path)?
        };
        (buf, false, None)
    } else {
        let raw = std::fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
        (decode(&raw, &ext)?.to_rgba8(), true, Some(raw))
    };

    // 旋转 / 通道是在像素上动刀，ICC 也得在这里补一次，
    // 否则一张 Display P3 的图转一下就退回「未管理」的颜色了
    if managed {
        if let Some(raw) = raw_opt.as_ref() {
            if let Some(p) = icc_profile(raw, &ext) {
                if p.needs_transform() {
                    p.apply(buf.as_mut());
                }
            }
        }
    }

    match ch {
        Channel::Rgb => {}
        Channel::Red | Channel::Green | Channel::Blue => {
            let idx = match ch {
                Channel::Red => 0,
                Channel::Green => 1,
                _ => 2,
            };
            for p in buf.pixels_mut() {
                let v = p.0[idx];
                p.0 = [v, v, v, 255];
            }
        }
        Channel::Gray => {
            for p in buf.pixels_mut() {
                let y = luma(p.0[0], p.0[1], p.0[2]);
                p.0 = [y, y, y, 255];
            }
        }
    }

    let buf = match i32::from(rot) % 360 {
        90 => image::imageops::rotate90(&buf),
        180 => image::imageops::rotate180(&buf),
        270 => image::imageops::rotate270(&buf),
        _ => buf,
    };

    Ok(encode_png_bytes(&buf))
}

// ---------- 动画（GIF / 动画 WebP / APNG） ----------

/// 逐帧动画：帧已经由 image crate 合成到整块画布上，直接取用
pub struct Anim {
    pub frames: Vec<Arc<Image>>,
    /// 与 frames 对应的 PNG 字节，打印当前帧时直接复用
    pub pngs: Vec<Vec<u8>>,
    /// 每帧停留时长
    pub delays: Vec<std::time::Duration>,
    /// 所有帧的 GPUI 图像资源是否已加载完成（播放前预热，避免首轮闪屏）
    pub preloaded: bool,
    pub w: u32,
    pub h: u32,
    /// 来源容器：GIF / WebP / APNG，信息卡上标一下
    pub kind: &'static str,
}

/// 帧数上限：再多就只播前 N 帧，避免把内存吃光
pub const MAX_FRAMES: usize = 240;

/// 把任意 AnimationDecoder 的帧序列收拢成统一的 Anim
/// （GIF / WebP / APNG 三家的迭代器都给整画布合成好的帧，left/top 都是 0，直接取 buffer）
fn collect_frames<F>(frames: F, kind: &'static str) -> Option<Anim>
where
    F: Iterator<Item = image::ImageResult<image::Frame>>,
{
    let mut out = Vec::new();
    let mut pngs = Vec::new();
    let mut delays = Vec::new();
    let mut w = 0;
    let mut h = 0;
    // 帧数之外再压一道总像素预算：240 帧 × 4K 也才两百多兆，超了就少播几帧
    const PIXEL_BUDGET: u64 = 300_000_000;
    let mut pixels = 0u64;
    for f in frames.take(MAX_FRAMES) {
        let f = f.ok()?;
        let (dw, dh) = f.buffer().dimensions();
        if dw == 0 || dh == 0 {
            continue;
        }
        w = dw;
        h = dh;
        pixels += u64::from(dw) * u64::from(dh);
        if pixels > PIXEL_BUDGET && !out.is_empty() {
            break;
        }
        // 各家 Delay 都是「分子/分母 毫秒」的比值，统一折算成毫秒
        let (num, den) = f.delay().numer_denom_ms();
        let ms = (u64::from(num) / u64::from(den.max(1))).clamp(20, 10_000);
        let png = encode_png_bytes(f.buffer());
        out.push(Arc::new(Image::from_bytes(ImageFormat::Png, png.clone())));
        pngs.push(png);
        delays.push(std::time::Duration::from_millis(ms));
    }
    if out.len() < 2 {
        return None;
    }
    Some(Anim {
        frames: out,
        pngs,
        delays,
        preloaded: false,
        w,
        h,
        kind,
    })
}

/// 从内存里的原始字节读多帧动图：GIF / 动画 WebP / APNG。静态图或单帧返回 None
fn anim_frames_from_raw(raw: &[u8], ext: &str) -> Option<Anim> {
    // 只对可能带动画的三种容器动手，别的格式直接跳过
    if !matches!(ext, "gif" | "webp" | "png") {
        return None;
    }

    match ext {
        "gif" => {
            use image::AnimationDecoder;
            let dec = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(raw)).ok()?;
            collect_frames(dec.into_frames(), "GIF")
        }
        "webp" => {
            use image::AnimationDecoder;
            let dec = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(raw)).ok()?;
            // 静态 WebP 也会给一帧，先问一句免得白发 PNG 编码
            if !dec.has_animation() {
                return None;
            }
            collect_frames(dec.into_frames(), "WebP")
        }
        "png" => {
            use image::AnimationDecoder;
            // 只有带 acTL 块的 PNG 才是 APNG；acTL 必须位于 IHDR 之后、IDAT 之前，
            // 扫文件头一小段就够，普通 PNG 直接返回，不去建解码器
            let head = &raw[..raw.len().min(4096)];
            if !head.windows(4).any(|w| w == b"acTL") {
                return None;
            }
            let dec = image::codecs::png::PngDecoder::new(std::io::Cursor::new(raw))
                .ok()?
                .apng()
                .ok()?;
            collect_frames(dec.into_frames(), "APNG")
        }
        _ => None,
    }
}

/// 量 SVG 的固有尺寸：先看 width/height，再退回 viewBox。（现在由 usvg 解析，保留作兜底参考）
#[allow(dead_code)]
pub fn svg_size(raw: &[u8]) -> Option<(u32, u32)> {
    let s = String::from_utf8_lossy(raw);
    let head: &str = match s.find('>') {
        Some(i) => &s[..i],
        None => &s[..],
    };

    fn grab<'a>(tag: &'a str, name: &str, quote: char) -> Option<&'a str> {
        let pat = format!("{name}={quote}");
        let i = tag.find(&pat)? + pat.len();
        let rest = &tag[i..];
        let j = rest.find(quote)?;
        Some(&rest[..j])
    }
    fn num(tag: &str, name: &str) -> Option<f64> {
        let v = grab(tag, name, '"').or_else(|| grab(tag, name, '\''))?;
        let t: String = v
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
            .collect();
        t.parse::<f64>().ok()
    }

    if let (Some(w), Some(h)) = (num(head, "width"), num(head, "height")) {
        if w >= 1.0 && h >= 1.0 {
            return Some((w.round() as u32, h.round() as u32));
        }
    }

    let vb = grab(head, "viewBox", '"').or_else(|| grab(head, "viewBox", '\''))?;
    let nums: Vec<f64> = vb
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .filter_map(|t| t.parse::<f64>().ok())
        .collect();
    if nums.len() >= 4 && nums[2] >= 1.0 && nums[3] >= 1.0 {
        return Some((nums[2].round() as u32, nums[3].round() as u32));
    }
    None
}

// ---------- 资源管理器缩略图（--thumb 模式） ----------

fn file_head_has_pdf(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 1024];
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let n = f.read(&mut head).unwrap_or(0);
    head[..n].windows(5).any(|w| w == b"%PDF-")
}

/// 在白色背景上合成缩略图（PDF/AI/EPS 页本身多为白底，透明部分按白底处理）
fn flatten_to_white(img: &image::RgbaImage) -> image::RgbaImage {
    let (w, h) = img.dimensions();
    let mut out = image::RgbaImage::new(w, h);
    for (dst, p) in out.pixels_mut().zip(img.pixels()) {
        let a = u32::from(p[3]);
        let inv = 255 - a;
        dst[0] = ((u32::from(p[0]) * a + 255 * inv + 127) / 255) as u8;
        dst[1] = ((u32::from(p[1]) * a + 255 * inv + 127) / 255) as u8;
        dst[2] = ((u32::from(p[2]) * a + 255 * inv + 127) / 255) as u8;
        dst[3] = 255;
    }
    out
}

/// 生成缩略图像素（最长边不超过 max_px）：PDF / 传统 AI 走 PDFium，EPS / 传统 AI 走 stet，
/// 其它格式用 image crate 解码。供资源管理器缩略图提供程序调用。
pub fn render_thumbnail_rgba(path: &Path, max_px: u32) -> Result<image::RgbaImage, String> {
    // OCR 需要比缩略图更高的分辨率，上限放宽到 4096；缩略图调用方仍按自己传入的尺寸使用
    let max_px = max_px.clamp(32, 4096);
    let ext = ext_of(path);
    if ext == "pdf" || (ext == "ai" && file_head_has_pdf(path)) {
        let img = crate::pdf::render_thumbnail(path, max_px)?;
        return Ok(flatten_to_white(&img));
    }
    // PSD / PSB：流式读取合成图（或内嵌缩略图），不把上 GB 的工程文件整个读进内存
    if is_psd_ext(&ext) {
        let meta = parse_psd_meta(path).map_err(|e| format!("PSD 解析失败：{e}"))?;
        let mut buf: Option<image::RgbaImage> = None;
        if meta.compression <= 1 {
            if let Ok(src) = PsdSource::from_meta(path, parse_psd_meta(path)?) {
                if let Ok((rgba, tw, th)) = src.overview_rgba(max_px) {
                    buf = image::RgbaImage::from_raw(tw, th, rgba);
                }
            }
        }
        if buf.is_none() {
            if let Some(jpeg) = meta.thumbnail.as_ref() {
                if let Ok(im) = image::load_from_memory(jpeg) {
                    let rgba = im.to_rgba8();
                    let (iw, ih) = rgba.dimensions();
                    let longest = iw.max(ih).max(1);
                    buf = Some(if longest > max_px {
                        let s = max_px as f32 / longest as f32;
                        image::imageops::thumbnail(
                            &rgba,
                            ((iw as f32 * s).round() as u32).max(1),
                            ((ih as f32 * s).round() as u32).max(1),
                        )
                    } else {
                        rgba
                    });
                }
            }
        }
        let rgba = buf.ok_or_else(|| "PSD 缩略图解码失败".to_string())?;
        return Ok(flatten_to_white(&rgba));
    }
    // EMF：GDI+ 按目标缩略图尺寸直接矢量光栅化
    if ext == "emf" {
        let doc = EmfDoc::open(path)?;
        let (lw, lh) = doc.logical_size();
        let scale = max_px as f32 / lw.max(lh) as f32;
        let w = ((lw as f32 * scale).round() as u32).clamp(1, max_px);
        let h = ((lh as f32 * scale).round() as u32).clamp(1, max_px);
        let img = doc.render_frac(0.0, 0.0, 1.0, 1.0, w, h)?;
        return Ok(flatten_to_white(&img));
    }
    // 超大 TIFF：走流式概览，避免把几百 MB / 上 GB 文件整图读入并展开
    if (ext == "tif" || ext == "tiff") && crate::tiled::is_large_candidate(path) {
        if let Ok(info) = crate::tiff::probe_file(path) {
            if let Some(fast) = crate::tiff::TiffFast::from_info(path, info) {
                let (w, h) = (fast.info.width, fast.info.height);
                let scale = max_px as f32 / w.max(h) as f32;
                let tw = ((w as f32 * scale).round() as u32).clamp(1, max_px);
                let th = ((h as f32 * scale).round() as u32).clamp(1, max_px);
                let (bgra, ow, oh) = fast.overview(tw, th)?;
                let mut rgba = bgra;
                for p in rgba.chunks_exact_mut(4) {
                    p.swap(0, 2);
                }
                let img = image::RgbaImage::from_raw(ow, oh, rgba)
                    .ok_or_else(|| "TIFF 缩略图尺寸不匹配".to_string())?;
                return Ok(flatten_to_white(&img));
            }
        }
    }
    // SVG / SVGZ：直接按目标缩略图尺寸矢量光栅化（不先渲染大图再缩小）
    if ext == "svg" || ext == "svgz" {
        let raw = std::fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
        let tree = svg_tree(&raw, path)?;
        let size = tree.size();
        let (iw, ih) = (size.width().max(1.0), size.height().max(1.0));
        let scale = (max_px as f32 / iw.max(ih)).min(4.0);
        let w = ((iw * scale).round() as u32).clamp(1, max_px * 4);
        let h = ((ih * scale).round() as u32).clamp(1, max_px * 4);
        let img = render_svg_tree(&tree, w, h)?;
        return Ok(flatten_to_white(&img));
    }
    let raw = std::fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
    if ext == "eps" || ext == "ai" {
        let doc = eps_doc_from_raw(&raw, &ext)?;
        let scale = max_px as f32 / doc.page_w.max(doc.page_h).max(1.0);
        let w = ((doc.page_w * scale).round() as u32).clamp(1, max_px);
        let h = ((doc.page_h * scale).round() as u32).clamp(1, max_px);
        let img = doc.render_frac(0.0, 0.0, 1.0, 1.0, w, h)?;
        return Ok(flatten_to_white(&img));
    }
    // 其它格式兜底：常规解码后按最长边缩小（相机 RAW 走 flashraw 显影）
    let img = if is_raw_ext(&ext) {
        decode_raw(&raw)?.buf
    } else {
        decode(&raw, &ext)?.to_rgba8()
    };
    let (iw, ih) = img.dimensions();
    let longest = iw.max(ih).max(1);
    let rgba = if longest > max_px {
        let scale = max_px as f32 / longest as f32;
        let nw = ((iw as f32 * scale).round() as u32).max(1);
        let nh = ((ih as f32 * scale).round() as u32).max(1);
        image::imageops::thumbnail(&img, nw, nh)
    } else {
        img
    };
    Ok(flatten_to_white(&rgba))
}

/// 写 32 位 BGRA 顶朝下 BMP：DIB 直接拷贝像素即可，避免在 Shell 扩展里再引入 PNG 解码依赖
pub fn write_thumbnail_bmp(path: &Path, img: &image::RgbaImage) -> Result<(), String> {
    let (w, h) = img.dimensions();
    let image_size = w
        .checked_mul(h)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| "缩略图尺寸过大".to_string())?;
    let file_size = 54u32
        .checked_add(image_size)
        .ok_or_else(|| "缩略图尺寸过大".to_string())?;
    let mut buf = Vec::with_capacity(file_size as usize);
    buf.extend_from_slice(b"BM");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&54u32.to_le_bytes());
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(w as i32).to_le_bytes());
    buf.extend_from_slice(&(-(h as i32)).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&32u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&image_size.to_le_bytes());
    buf.extend_from_slice(&2835i32.to_le_bytes());
    buf.extend_from_slice(&2835i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    for p in img.pixels() {
        buf.push(p[2]);
        buf.push(p[1]);
        buf.push(p[0]);
        buf.push(255);
    }
    std::fs::write(path, &buf).map_err(|e| format!("写入缩略图失败：{e}"))
}

