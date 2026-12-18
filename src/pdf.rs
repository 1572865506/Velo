//! PDF 文档查看：内嵌 PDFium 动态库（单 exe 分发，首次使用时释放到本地目录），
//! 负责页面光栅化、书签大纲解析与文档基础信息读取。

use std::io::Cursor;
use std::os::raw::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

#[cfg(windows)]
use std::os::windows::fs::FileExt;

static NEXT_DOC_ID: AtomicU64 = AtomicU64::new(1);

/// 屏幕显示时允许的最小整页光栅宽度。缩得很小时也按真实屏幕像素重绘，
/// 避免把高分辨率整页图交给 GPU 暴力缩小造成文字发虚 / 锯齿。
pub const MIN_RENDER_WIDTH: u32 = 64;

/// PDF 的 1 pt = 1/72 英寸；按 Windows / CSS 标准 96 DPI 换算，
/// 100%（1:1）时 1 pt 对应 96/72 个逻辑像素。GPUI 的逻辑像素会再乘系统缩放比，
/// 因此 1:1 下 PDF 的物理显示尺寸与 2345 等常见看图器的标准刻度一致。
pub const LOGICAL_PX_PER_PT: f32 = 96.0 / 72.0;

/// 按 PDF 原始 pt 宽度换算 100% 视图下的逻辑像素宽度（不再套用人为的最小/最大宽度，
/// 否则小页面会被放大、大页面会被压缩，导致缩放百分比和 1:1 失真）。
pub fn display_width_for_points(pw: f32) -> u32 {
    (pw.max(1.0) * LOGICAL_PX_PER_PT).round().max(1.0) as u32
}

/// 判断是否为中日韩等全角字符（这类字之间不补空格）
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x3000..=0x303F)
}

/// 中文标点：全角标点自带右侧留白，后面不能再补空格
fn is_cjk_punct(c: char) -> bool {
    matches!(
        c,
        '：' | '，' | '。' | '；' | '！' | '？' | '、' | '）' | '】' | '》' | '”' | '…' | '—' | '·'
    )
}

/// 进程内所有 PDFium 调用（pdfium-render 封装的调用与下方直接 FFI 的局部渲染）串行化，
/// 防止两条路径同时进入非线程安全的 PDFium 原生库。
static PDF_LOCK: Mutex<()> = Mutex::new(());

fn lock_pdfium() -> MutexGuard<'static, ()> {
    PDF_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

use pdfium_render::prelude::{
    PdfColor, PdfDocument, PdfRenderConfig, PdfSearchOptions, Pdfium,
};

/// 编译时把 pdfium.dll 嵌进 exe，运行时不用用户额外带 DLL。
static PDFIUM_DLL: &[u8] = include_bytes!("../assets/pdfium.dll");

static PDFIUM: OnceLock<Result<Pdfium, String>> = OnceLock::new();

fn native_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Velo").join("native")
}

/// 把内嵌的 pdfium.dll 释放到本地目录（长度一致就直接复用），返回 dll 路径
fn ensure_pdfium_dll() -> Result<PathBuf, String> {
    let dir = native_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 PDF 运行目录失败：{e}"))?;
    let path = dir.join("pdfium.dll");
    let same = std::fs::metadata(&path)
        .map(|m| m.len() == PDFIUM_DLL.len() as u64)
        .unwrap_or(false);
    if !same {
        // 先写临时文件再替换，避免半截写入后下次启动误判
        let tmp = dir.join("pdfium.dll.tmp");
        std::fs::write(&tmp, PDFIUM_DLL).map_err(|e| format!("释放 PDF 运行库失败：{e}"))?;
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        std::fs::rename(&tmp, &path).map_err(|e| format!("写入 PDF 运行库失败：{e}"))?;
    }
    Ok(path)
}

fn pdfium() -> Result<&'static Pdfium, String> {
    let res = PDFIUM.get_or_init(|| {
        let dll = ensure_pdfium_dll()?;
        let bindings = Pdfium::bind_to_library(&dll)
            .map_err(|e| format!("加载 PDF 运行库失败：{e}"))?;
        Ok(Pdfium::new(bindings))
    });
    match res {
        Ok(p) => Ok(p),
        Err(e) => Err(e.clone()),
    }
}

// ---------------------------------------------------------------------------
// 高倍局部渲染：直接在 PDFium 原生句柄上临时裁剪 CropBox 再光栅化。
// 原因：pdfium-render 的 set_origin(-x0,-y0) / set_matrix 路径在整页虚拟尺寸
// 达到数万像素（例如 4000%）时会被 PDFium 裁成空白；而给临时文档页面设置
// CropBox 后按视口像素大小渲染，可以稳定输出清晰的矢量局部。
// ---------------------------------------------------------------------------

type FnLoadMem = unsafe extern "system" fn(*const u8, i32, *const u8) -> *mut c_void;
type FnLoadMem64 = unsafe extern "system" fn(*const u8, usize, *const u8) -> *mut c_void;
type FnLoadPage = unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void;
type FnGetBox = unsafe extern "system" fn(*mut c_void, *mut f32, *mut f32, *mut f32, *mut f32) -> i32;
type FnSetCrop = unsafe extern "system" fn(*mut c_void, f32, f32, f32, f32);
type FnGetRotation = unsafe extern "system" fn(*mut c_void) -> i32;
type FnCreateBmp = unsafe extern "system" fn(i32, i32, i32, *mut c_void, i32) -> *mut c_void;
type FnFillRect = unsafe extern "system" fn(*mut c_void, i32, i32, i32, i32, u32);
type FnRender = unsafe extern "system" fn(*mut c_void, *mut c_void, i32, i32, i32, i32, i32, i32);
type FnGetBuf = unsafe extern "system" fn(*mut c_void) -> *mut u8;
type FnGetStride = unsafe extern "system" fn(*mut c_void) -> i32;
type FnVoid = unsafe extern "system" fn(*mut c_void);
type FnLoadCustom = unsafe extern "system" fn(*mut FpdfFileAccess, *const u8) -> *mut c_void;
type FnGetPageCount = unsafe extern "system" fn(*mut c_void) -> i32;
type FnGetPageSizeByIndex =
    unsafe extern "system" fn(*mut c_void, i32, *mut f64, *mut f64) -> i32;

#[repr(C)]
struct FpdfFileAccess {
    m_file_len: u32,
    m_get_block: Option<unsafe extern "C" fn(*mut c_void, u32, *mut u8, u32) -> i32>,
    m_param: *mut c_void,
}

struct RawPdfium {
    load_mem64: Option<FnLoadMem64>,
    load_mem: FnLoadMem,
    load_custom_document: Option<FnLoadCustom>,
    get_page_count: FnGetPageCount,
    get_page_size_by_index: FnGetPageSizeByIndex,
    load_page: FnLoadPage,
    get_crop_box: FnGetBox,
    get_media_box: FnGetBox,
    set_crop_box: FnSetCrop,
    get_rotation: Option<FnGetRotation>,
    create_bitmap_ex: FnCreateBmp,
    fill_rect: FnFillRect,
    render_page_bitmap: FnRender,
    bitmap_get_buffer: FnGetBuf,
    bitmap_get_stride: FnGetStride,
    bitmap_destroy: FnVoid,
    close_page: FnVoid,
    close_document: FnVoid,
}

unsafe impl Send for RawPdfium {}
unsafe impl Sync for RawPdfium {}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(h: *mut c_void, name: *const u8) -> *const c_void;
}

fn raw_pdfium() -> Result<&'static RawPdfium, String> {
    static RAW: OnceLock<Result<RawPdfium, String>> = OnceLock::new();
    let res = RAW.get_or_init(|| unsafe {
        let hmod = GetModuleHandleA(b"pdfium.dll\0".as_ptr());
        if hmod.is_null() {
            return Err("PDF 运行库尚未加载".to_string());
        }
        unsafe fn sym<T: Copy>(hmod: *mut c_void, name: &str) -> Result<T, String> {
            let cname = std::ffi::CString::new(name).map_err(|e| e.to_string())?;
            let p = GetProcAddress(hmod, cname.as_ptr() as *const u8);
            if p.is_null() {
                return Err(format!("PDF 运行库缺少接口：{name}"));
            }
            Ok(std::mem::transmute_copy::<*const c_void, T>(&p))
        }
        let load_mem64 = sym::<FnLoadMem64>(hmod, "FPDF_LoadMemDocument64").ok();
        Ok(RawPdfium {
            load_mem64,
            load_mem: sym(hmod, "FPDF_LoadMemDocument")?,
            load_custom_document: sym::<FnLoadCustom>(hmod, "FPDF_LoadCustomDocument").ok(),
            get_page_count: sym(hmod, "FPDF_GetPageCount")?,
            get_page_size_by_index: sym(hmod, "FPDF_GetPageSizeByIndex")?,
            load_page: sym(hmod, "FPDF_LoadPage")?,
            get_crop_box: sym(hmod, "FPDFPage_GetCropBox")?,
            get_media_box: sym(hmod, "FPDFPage_GetMediaBox")?,
            set_crop_box: sym(hmod, "FPDFPage_SetCropBox")?,
            get_rotation: sym(hmod, "FPDFPage_GetRotation").ok(),
            create_bitmap_ex: sym(hmod, "FPDFBitmap_CreateEx")?,
            fill_rect: sym(hmod, "FPDFBitmap_FillRect")?,
            render_page_bitmap: sym(hmod, "FPDF_RenderPageBitmap")?,
            bitmap_get_buffer: sym(hmod, "FPDFBitmap_GetBuffer")?,
            bitmap_get_stride: sym(hmod, "FPDFBitmap_GetStride")?,
            bitmap_destroy: sym(hmod, "FPDFBitmap_Destroy")?,
            close_page: sym(hmod, "FPDF_ClosePage")?,
            close_document: sym(hmod, "FPDF_CloseDocument")?,
        })
    });
    match res {
        Ok(r) => Ok(r),
        Err(e) => Err(e.clone()),
    }
}

unsafe extern "C" fn fpdf_read_block(
    param: *mut c_void,
    position: u32,
    buf: *mut u8,
    size: u32,
) -> i32 {
    if param.is_null() || buf.is_null() {
        return 0;
    }
    let file = &*(param as *const std::fs::File);
    let slice = std::slice::from_raw_parts_mut(buf, size as usize);
    #[cfg(windows)]
    {
        match file.seek_read(slice, position as u64) {
            Ok(n) if n == size as usize => return 1,
            _ => return 0,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (file, slice, position);
        0
    }
}

/// 按需读取磁盘上的 PDF（FPDF_LoadCustomDocument），避免为了查页尺寸或局部渲染
/// 把几百 MB 的 PDF 整个读进内存 / 反复全量读盘。
struct RawFileDoc {
    raw: &'static RawPdfium,
    doc: *mut c_void,
    _file: Box<std::fs::File>,
    _access: Box<FpdfFileAccess>,
}

unsafe impl Send for RawFileDoc {}

impl RawFileDoc {
    fn open(raw: &'static RawPdfium, path: &Path) -> Result<Self, String> {
        let f = std::fs::File::open(path).map_err(|e| format!("读取 PDF 文件失败：{e}"))?;
        let len = f
            .metadata()
            .map_err(|e| format!("读取 PDF 文件信息失败：{e}"))?
            .len();
        if len > u32::MAX as u64 {
            return Err("PDF 文件超过 4GB，暂不支持局部渲染".to_string());
        }
        let file = Box::new(f);
        let param = (&*file as *const std::fs::File) as *mut c_void;
        let mut access = Box::new(FpdfFileAccess {
            m_file_len: len as u32,
            m_get_block: Some(fpdf_read_block),
            m_param: param,
        });
        let loader = raw
            .load_custom_document
            .ok_or_else(|| "PDF 运行库不支持按需读取".to_string())?;
        let doc = unsafe { loader(&mut *access as *mut FpdfFileAccess, std::ptr::null()) };
        if doc.is_null() {
            return Err("打开 PDF 临时文档失败".to_string());
        }
        Ok(Self {
            raw,
            doc,
            _file: file,
            _access: access,
        })
    }

    fn page_size(&self, index: i32) -> Option<(f32, f32)> {
        let mut w = 0f64;
        let mut h = 0f64;
        let ok = unsafe {
            (self.raw.get_page_size_by_index)(self.doc, index, &mut w, &mut h)
        };
        if ok != 0 && w > 0.0 && h > 0.0 {
            Some((w as f32, h as f32))
        } else {
            None
        }
    }
}

impl Drop for RawFileDoc {
    fn drop(&mut self) {
        unsafe {
            (self.raw.close_document)(self.doc);
        }
    }
}

/// 内存 PDF 的临时光栅化文档：复用同一个原生文档，避免每次局部重绘都重新解析几十 MB。
struct RawMemDoc {
    raw: &'static RawPdfium,
    doc: *mut c_void,
}

unsafe impl Send for RawMemDoc {}

impl RawMemDoc {
    fn open(raw: &'static RawPdfium, bytes: &[u8]) -> Result<Self, String> {
        let doc = unsafe {
            if let Some(f) = raw.load_mem64 {
                f(bytes.as_ptr(), bytes.len(), std::ptr::null())
            } else {
                if bytes.len() > i32::MAX as usize {
                    return Err("PDF 体积过大，无法进行局部渲染".to_string());
                }
                (raw.load_mem)(bytes.as_ptr(), bytes.len() as i32, std::ptr::null())
            }
        };
        if doc.is_null() {
            return Err("局部渲染时打开 PDF 临时文档失败".to_string());
        }
        Ok(Self { raw, doc })
    }
}

impl Drop for RawMemDoc {
    fn drop(&mut self) {
        unsafe {
            (self.raw.close_document)(self.doc);
        }
    }
}

/// 一次性读取所有页尺寸：FPDF_GetPageSizeByIndex 不需要逐页 LoadPage，
/// 几千页的 PDF 从数秒降到几百毫秒。
fn raw_page_sizes(path: &Path, pages: usize) -> Option<Vec<(f32, f32)>> {
    let raw = raw_pdfium().ok()?;
    let rd = RawFileDoc::open(raw, path).ok()?;
    let count = unsafe { (raw.get_page_count)(rd.doc) }.max(0) as usize;
    if count == 0 {
        return None;
    }
    let n = pages.min(count);
    let mut out = Vec::with_capacity(pages);
    let mut known = 0usize;
    for i in 0..n {
        match rd.page_size(i as i32) {
            Some(sz) => {
                known += 1;
                out.push(sz);
            }
            None => out.push((595.0, 842.0)),
        }
    }
    while out.len() < pages {
        out.push((595.0, 842.0));
    }
    if known > 0 {
        Some(out)
    } else {
        None
    }
}

/// 用临时文档 + CropBox 方式把页面局部区域光栅化成紧排的 BGRA 像素（可直接上传 GPU）。
#[allow(clippy::too_many_arguments)]
fn raw_render_region_doc(
    raw: &'static RawPdfium,
    doc: *mut c_void,
    index: usize,
    page_px_w: u32,
    page_px_h: u32,
    x0: u32,
    y0: u32,
    out_w: u32,
    out_h: u32,
    fallback_points: (f32, f32),
    print_quality: bool,
) -> Result<Vec<u8>, String> {
    render_region_on_doc(
        raw,
        doc,
        index,
        page_px_w,
        page_px_h,
        x0,
        y0,
        out_w,
        out_h,
        fallback_points,
        print_quality,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_region_on_doc(
    raw: &RawPdfium,
    doc: *mut c_void,
    index: usize,
    page_px_w: u32,
    page_px_h: u32,
    x0: u32,
    y0: u32,
    out_w: u32,
    out_h: u32,
    fallback_points: (f32, f32),
    print_quality: bool,
) -> Result<Vec<u8>, String> {
    let page_px_w = page_px_w.max(1);
    let page_px_h = page_px_h.max(1);
    let out_w = out_w.max(1);
    let out_h = out_h.max(1);

    // 把虚拟整页像素坐标里的可见区域归一化到 0..1，再换算到页面 CropBox/MediaBox 坐标
    let u0 = (x0 as f32 / page_px_w as f32).clamp(0.0, 1.0);
    let u1 = ((x0.saturating_add(out_w)) as f32 / page_px_w as f32).clamp(0.0, 1.0);
    let v0 = (y0 as f32 / page_px_h as f32).clamp(0.0, 1.0);
    let v1 = ((y0.saturating_add(out_h)) as f32 / page_px_h as f32).clamp(0.0, 1.0);

    unsafe {
        let page = (raw.load_page)(doc, index as i32);
        if page.is_null() {
            return Err(format!("读取第 {} 页失败", index + 1));
        }

        let mut l = 0f32;
        let mut b = 0f32;
        let mut r = 0f32;
        let mut t = 0f32;
        let mut ok = (raw.get_crop_box)(page, &mut l, &mut b, &mut r, &mut t) != 0;
        if !ok {
            ok = (raw.get_media_box)(page, &mut l, &mut b, &mut r, &mut t) != 0;
        }
        // PDFium 的页面盒接口只读取页面对象自身的 /MediaBox、/CropBox；
        // 若继承自 pages 树（如 Sphinx 生成的 PDF），接口会返回 0。此时退回到
        // 已由 FPDF_GetPageSizeByIndex 取到的页面 pt 尺寸，保证局部裁剪仍可渲染。
        if (!ok || (r - l).abs() < 0.01 || (t - b).abs() < 0.01)
            && fallback_points.0 > 0.01
            && fallback_points.1 > 0.01
        {
            l = 0.0;
            b = 0.0;
            r = fallback_points.0;
            t = fallback_points.1;
            ok = true;
        }
        if !ok || (r - l).abs() < 0.01 || (t - b).abs() < 0.01 {
            (raw.close_page)(page);
            return Err(format!("第 {} 页页面尺寸无效", index + 1));
        }
        let w0 = r - l;
        let h0 = t - b;
        let rot = raw
            .get_rotation
            .map(|f| f(page).rem_euclid(4))
            .unwrap_or(0);
        // 将屏幕方向（左上原点）的归一化区域映射到 PDF 页面坐标（左下原点），
        // 兼容页面自带 /Rotate 旋转。
        let (cl, cr, cb, ct) = match rot {
            1 => (
                l + v0 * w0,
                l + v1 * w0,
                b + u0 * h0,
                b + u1 * h0,
            ),
            2 => (
                r - u1 * w0,
                r - u0 * w0,
                b + v0 * h0,
                b + v1 * h0,
            ),
            3 => (
                r - v1 * w0,
                r - v0 * w0,
                t - u1 * h0,
                t - u0 * h0,
            ),
            _ => (
                l + u0 * w0,
                l + u1 * w0,
                t - v1 * h0,
                t - v0 * h0,
            ),
        };
        if cr - cl < 0.01 || ct - cb < 0.01 {
            (raw.close_page)(page);
            // 区域完全落在页面外：返回纯白图
            return Ok(vec![255u8; (out_w as usize) * (out_h as usize) * 4]);
        }
        (raw.set_crop_box)(page, cl, cb, cr, ct);
        // FPDFPage_SetCropBox 只更新页面字典，当前已加载的 page 仍缓存旧页面尺寸，
        // 直接渲染会得到整页/空白；必须关闭并重新 LoadPage 让 PDFium 重新计算裁剪后的页面框。
        (raw.close_page)(page);
        let page = (raw.load_page)(doc, index as i32);
        if page.is_null() {
            return Err(format!("重新加载第 {} 页失败", index + 1));
        }
        // 渲染完成后把页面的 CropBox 恢复原值，保证复用的临时文档下一次仍能拿到原始页面框
        unsafe fn restore_crop_box(
            raw: &RawPdfium,
            doc: *mut c_void,
            index: usize,
            l: f32,
            b: f32,
            r: f32,
            t: f32,
        ) {
            unsafe {
                let p = (raw.load_page)(doc, index as i32);
                if !p.is_null() {
                    (raw.set_crop_box)(p, l, b, r, t);
                    (raw.close_page)(p);
                }
            }
        }

        let bmp = (raw.create_bitmap_ex)(
            out_w as i32,
            out_h as i32,
            4, // FPDFBitmap_BGRA
            std::ptr::null_mut(),
            0,
        );
        if bmp.is_null() {
            (raw.close_page)(page);
            restore_crop_box(raw, doc, index, l, b, r, t);
            return Err("创建 PDF 局部渲染位图失败".to_string());
        }
        (raw.fill_rect)(bmp, 0, 0, out_w as i32, out_h as i32, 0xFFFFFFFF);
        let mut flags = 0x01; // FPDF_ANNOT
        if print_quality {
            flags |= 0x800; // FPDF_PRINTING
        }
        (raw.render_page_bitmap)(
            bmp,
            page,
            0,
            0,
            out_w as i32,
            out_h as i32,
            0,
            flags,
        );
        let stride = (raw.bitmap_get_stride)(bmp).max(0) as usize;
        let buf = (raw.bitmap_get_buffer)(bmp);
        if buf.is_null() || stride < out_w as usize * 4 {
            (raw.bitmap_destroy)(bmp);
            (raw.close_page)(page);
            restore_crop_box(raw, doc, index, l, b, r, t);
            return Err("读取 PDF 局部渲染位图失败".to_string());
        }
        let row_bytes = out_w as usize * 4;
        let mut bgra = Vec::with_capacity(row_bytes * out_h as usize);
        if stride == row_bytes {
            bgra.extend_from_slice(std::slice::from_raw_parts(buf, row_bytes * out_h as usize));
        } else {
            for yy in 0..out_h as usize {
                let row = std::slice::from_raw_parts(buf.add(yy * stride), row_bytes);
                bgra.extend_from_slice(row);
            }
        }
        (raw.bitmap_destroy)(bmp);
        (raw.close_page)(page);
        restore_crop_box(raw, doc, index, l, b, r, t);
        Ok(bgra)
    }
}

/// 书签 / 目录树里的一项（已按树的顺序拍平成列表）
#[derive(Clone)]
pub struct OutlineItem {
    pub title: String,
    /// 目标页（从 0 开始）；书签只有 URL 动作等拿不到页码时为 None
    pub page: Option<usize>,
    pub depth: usize,
}

/// 渲染出的一页位图（PNG 字节 + 像素尺寸）
pub struct RenderedPage {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 渲染出的一页/一块像素（紧排 BGRA，可直接构造 GPUI RenderImage）
pub struct PixelPage {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// PDF 内容搜索的一处命中：页码 + 归一化到 0..1 的高亮矩形（x0, y0, x1, y1）
#[derive(Clone)]
pub struct SearchHit {
    pub page: usize,
    pub rects: Vec<[f32; 4]>,
}

/// PDF 文本层里的一个字符：用于鼠标框选、高亮和复制。
/// rect 为归一化到页面 0..1 的左上/右下坐标（屏幕方向，y 向下）。
#[derive(Clone)]
pub struct TextChar {
    pub ch: char,
    pub rect: [f32; 4],
    pub line: usize,
}

/// 内嵌文本层合并后的一行：可直接交给 OCR 覆盖层渲染
#[derive(Clone, Debug)]
pub struct TextRun {
    pub text: String,
    /// 归一化墨迹框（未旋转页面，y 向下）
    pub rect: [f32; 4],
    /// 字号占页高的比例
    pub em: f32,
}

/// 顺时针旋转 BGRA 像素 90/180/270 度（纯拷贝，无插值，不会降低清晰度）
/// 2×2 盒式降采样（BGRA）：用于 PDF 页面的 2 倍超采样抗锯齿。
/// PDFium 单次光栅化对小字号细笔画（尤其楷体等 CJK 字体）只做基础 AA，
/// 笔画边缘容易断续、发虚；先按 2 倍分辨率渲染再求平均，可以得到更连续平滑的笔画。
fn downsample_2x_bgra(bgra: Vec<u8>, w: u32, h: u32) -> (Vec<u8>, u32, u32) {
    let (wu, hu) = (w as usize, h as usize);
    if wu < 2 || hu < 2 || bgra.len() < wu * hu * 4 {
        return (bgra, w, h);
    }
    let ow = wu / 2;
    let oh = hu / 2;
    let mut out = vec![0u8; ow * oh * 4];
    for y in 0..oh {
        let r0 = (2 * y) * wu * 4;
        let r1 = (2 * y + 1) * wu * 4;
        let drow = y * ow * 4;
        for x in 0..ow {
            let p00 = r0 + 2 * x * 4;
            let p10 = r1 + 2 * x * 4;
            let dst = drow + x * 4;
            for c in 0..4 {
                let sum = bgra[p00 + c] as u32
                    + bgra[p00 + 4 + c] as u32
                    + bgra[p10 + c] as u32
                    + bgra[p10 + 4 + c] as u32;
                out[dst + c] = ((sum + 2) >> 2) as u8;
            }
        }
    }
    (out, ow as u32, oh as u32)
}

pub fn rotate_bgra(bgra: Vec<u8>, w: u32, h: u32, rot: u16) -> (Vec<u8>, u32, u32) {
    let rot = ((rot % 360) / 90) as u8;
    if rot == 0 || w == 0 || h == 0 {
        return (bgra, w, h);
    }
    let (wu, hu) = (w as usize, h as usize);
    if bgra.len() < wu * hu * 4 {
        return (bgra, w, h);
    }
    if rot == 2 {
        let mut out = vec![0u8; wu * hu * 4];
        let pixels = wu * hu;
        for i in 0..pixels {
            let src = (pixels - 1 - i) * 4;
            let dst = i * 4;
            out[dst..dst + 4].copy_from_slice(&bgra[src..src + 4]);
        }
        return (out, w, h);
    }
    let (nw, nh) = (hu, wu);
    let mut out = vec![0u8; nw * nh * 4];
    if rot == 1 {
        // 顺时针 90°：new(x', y') = old(x = y', y = h - 1 - x')
        for yp in 0..nh {
            for xp in 0..nw {
                let ox = yp;
                let oy = hu - 1 - xp;
                let s = (oy * wu + ox) * 4;
                let d = (yp * nw + xp) * 4;
                out[d..d + 4].copy_from_slice(&bgra[s..s + 4]);
            }
        }
    } else {
        // 顺时针 270°（逆时针 90°）：new(x', y') = old(x = w - 1 - y', y = x')
        for yp in 0..nh {
            for xp in 0..nw {
                let ox = wu - 1 - yp;
                let oy = xp;
                let s = (oy * wu + ox) * 4;
                let d = (yp * nw + xp) * 4;
                out[d..d + 4].copy_from_slice(&bgra[s..s + 4]);
            }
        }
    }
    (out, nw as u32, nh as u32)
}

/// 把旋转后页面上的局部矩形映射回未旋转源页面坐标：
/// 返回 (源宽, 源高, x, y, w, h)
pub fn rotate_region_to_source(
    page_px_w: u32,
    page_px_h: u32,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    rot: u16,
) -> (u32, u32, u32, u32, u32, u32) {
    let rot = ((rot % 360) / 90) as u8;
    match rot {
        1 => (
            page_px_h,
            page_px_w,
            y0,
            page_px_w.saturating_sub(x0 + w),
            h,
            w,
        ),
        2 => (
            page_px_w,
            page_px_h,
            page_px_w.saturating_sub(x0 + w),
            page_px_h.saturating_sub(y0 + h),
            w,
            h,
        ),
        3 => (
            page_px_h,
            page_px_w,
            page_px_h.saturating_sub(y0 + h),
            x0,
            h,
            w,
        ),
        _ => (page_px_w, page_px_h, x0, y0, w, h),
    }
}

pub struct PdfDocState {
    /// 本次打开的唯一标识，用来丢弃过期的后台缩略图任务
    pub id: u64,
    doc: PdfDocument<'static>,
    pub pages: usize,
    pub outline: Arc<Vec<OutlineItem>>,
    pub version: String,
    pub title: Option<String>,
    /// 每页的 pt 尺寸（宽, 高），用于侧栏文档信息和渲染目标宽度估算
    pub page_sizes: Vec<(f32, f32)>,
    /// 原文件路径与可选的内存副本：高倍局部渲染需要另开临时 PDFium 文档
    path: PathBuf,
    /// 局部渲染复用的临时文档（声明在 raw_bytes 前，确保先关闭文档再释放字节缓冲）
    crop_file_doc: Mutex<Option<RawFileDoc>>,
    crop_mem_doc: Mutex<Option<RawMemDoc>>,
    raw_bytes: Option<Arc<Vec<u8>>>,
}

// pdfium-render 默认开启 thread_safe，内部所有调用都会串行化
unsafe impl Send for PdfDocState {}
unsafe impl Sync for PdfDocState {}

impl PdfDocState {
    pub fn open(path: &Path) -> Result<Self, String> {
        let _guard = lock_pdfium();
        let pdfium = pdfium()?;
        let path_buf = path.to_path_buf();
        // 64MB 以内的 PDF 缓存一份字节，局部渲染时免去反复读盘
        let raw_bytes = std::fs::metadata(path)
            .ok()
            .filter(|m| m.len() <= 64 * 1024 * 1024)
            .and_then(|_| std::fs::read(path).ok())
            .map(Arc::new);
        let doc = pdfium.load_pdf_from_file(path, None).map_err(|e| {
            let s = e.to_string();
            if s.to_lowercase().contains("password") || s.to_lowercase().contains("security") {
                "PDF 已加密，需要密码才能打开（当前版本暂不支持输入密码）".to_string()
            } else {
                format!("PDF 打开失败：{e}")
            }
        })?;
        let pages = doc.pages().len() as usize;
        if pages == 0 {
            return Err("PDF 文档没有页面".to_string());
        }

        let version = match format!("{:?}", doc.version()) {
            v if v.starts_with("Pdf") => v.replacen("Pdf", "PDF ", 1).replace('_', "."),
            v => v,
        };

        let mut outline = Vec::new();
        for bm in doc.bookmarks().iter() {
            let Some(title) = bm.title() else { continue };
            let title = title.trim().to_string();
            if title.is_empty() {
                continue;
            }
            let page = bm
                .destination()
                .and_then(|d| d.page_index().ok())
                .map(|p| p as usize);
            let mut depth = 0usize;
            let mut cur = bm.parent();
            while let Some(p) = cur {
                depth += 1;
                cur = p.parent();
                if depth > 32 {
                    break;
                }
            }
            outline.push(OutlineItem { title, page, depth });
        }

        // 先用原生索引接口一次性拿全部页尺寸（几千页约 0.3 秒）；
        // 逐个 pages().get() 会触发 LoadPage，8138 页要 8 秒以上。
        let page_sizes = match raw_page_sizes(path, pages) {
            Some(v) => v,
            None => {
                let mut v = Vec::with_capacity(pages);
                for i in 0..pages {
                    if let Ok(p) = doc.pages().get(i as i32) {
                        v.push((p.width().value.max(1.0), p.height().value.max(1.0)));
                    } else {
                        v.push((595.0, 842.0));
                    }
                }
                v
            }
        };
        let title = doc
            .metadata()
            .get(pdfium_render::prelude::PdfDocumentMetadataTagType::Title)
            .map(|t| t.value().trim().to_string())
            .filter(|s| !s.is_empty());

        Ok(Self {
            id: NEXT_DOC_ID.fetch_add(1, Ordering::Relaxed),
            doc,
            pages,
            outline: Arc::new(outline),
            version,
            title,
            page_sizes,
            path: path_buf,
            crop_file_doc: Mutex::new(None),
            crop_mem_doc: Mutex::new(None),
            raw_bytes,
        })
    }

    /// 页面光栅化到指定像素宽度，结果编码成 PNG
    pub fn render_page(&self, index: usize, target_width: u32) -> Result<RenderedPage, String> {
        self.render_page_raw(index, target_width.clamp(160, 6000), true)
    }

    /// 页面光栅化到指定像素宽度，直接返回紧排 BGRA 像素（供 GPUI RenderImage 上传，免 PNG 编解码）
    pub fn render_page_pixels(
        &self,
        index: usize,
        target_width: u32,
        print_quality: bool,
    ) -> Result<PixelPage, String> {
        if index >= self.pages {
            return Err("页码超出范围".to_string());
        }
        let max_w = self.max_render_width(index);
        let min_w = f32::from(MIN_RENDER_WIDTH as u16);
        let target_width = (target_width as f32)
            .clamp(min_w, max_w.max(min_w))
            .round()
            .max(1.0) as i32;
        let _guard = lock_pdfium();
        let page = self
            .doc
            .pages()
            .get(index as i32)
            .map_err(|e| format!("读取第 {} 页失败：{e}", index + 1))?;
        let (pw, ph) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        let target_height = ((target_width as f32) * ph / pw).round().max(1.0) as i32;
        // 屏幕显示用的整页光栅化：在像素预算允许时先按 2 倍分辨率渲染，再盒式降采样，
        // 让细笔画 CJK 字体（如楷体）在小字号下也保持平滑、不出现断笔或锯齿。
        let ss: i32 = if target_width * 2 <= 6000
            && (i64::from(target_width) * 2) * (i64::from(target_height) * 2) <= 36_000_000
        {
            2
        } else {
            1
        };
        let render_w = target_width * ss;
        let render_h = target_height * ss;
        let config = PdfRenderConfig::new()
            .set_target_size(render_w, render_h)
            .set_clear_color(PdfColor::WHITE)
            .use_print_quality(print_quality)
            .render_annotations(true)
            // 保持 PDFium 原生 BGRA 通道顺序，直接喂给 RenderImage
            .set_reverse_byte_order(false);
        let bitmap = page
            .render_with_config(&config)
            .map_err(|e| format!("渲染第 {} 页失败：{e}", index + 1))?;
        let mut w = bitmap.width() as u32;
        let mut h = bitmap.height() as u32;
        let raw = bitmap.as_raw_bytes();
        let row_bytes = w as usize * 4;
        let mut bgra = if raw.len() == row_bytes * h as usize {
            raw
        } else {
            let stride = (raw.len() / h.max(1) as usize).max(row_bytes);
            let mut out = Vec::with_capacity(row_bytes * h as usize);
            for y in 0..h as usize {
                let start = y * stride;
                if start + row_bytes <= raw.len() {
                    out.extend_from_slice(&raw[start..start + row_bytes]);
                } else {
                    out.resize((y + 1) * row_bytes, 255);
                }
            }
            out
        };
        if ss == 2 {
            let (out, ow, oh) = downsample_2x_bgra(bgra, w, h);
            bgra = out;
            w = ow;
            h = oh;
        }
        Ok(PixelPage {
            bgra,
            width: w,
            height: h,
        })
    }

    /// 目录缩略图：低分辨率光栅化，返回 PNG 字节
    pub fn render_thumb(&self, index: usize) -> Result<Vec<u8>, String> {
        self.render_page_raw(index, 360, false).map(|r| r.png)
    }

    fn render_page_raw(
        &self,
        index: usize,
        target_width: u32,
        print_quality: bool,
    ) -> Result<RenderedPage, String> {
        if index >= self.pages {
            return Err("页码超出范围".to_string());
        }
        let _guard = lock_pdfium();
        let page = self
            .doc
            .pages()
            .get(index as i32)
            .map_err(|e| format!("读取第 {} 页失败：{e}", index + 1))?;
        let (pw, ph) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        let target_width = target_width.clamp(160, 6000) as i32;
        let target_height = ((target_width as f32) * ph / pw).round().max(1.0) as i32;
        let config = PdfRenderConfig::new()
            .set_target_size(target_width, target_height)
            .set_clear_color(PdfColor::WHITE)
            .use_print_quality(print_quality)
            .render_annotations(true);
        let bitmap = page
            .render_with_config(&config)
            .map_err(|e| format!("渲染第 {} 页失败：{e}", index + 1))?;
        let w = bitmap.width() as u32;
        let h = bitmap.height() as u32;
        let rgba = bitmap.as_rgba_bytes();
        let img = image::RgbaImage::from_raw(w, h, rgba)
            .ok_or_else(|| "PDF 页面像素数据尺寸不匹配".to_string())?;
        let png = crate::viewer::encode_png_bytes(&img);
        Ok(RenderedPage {
            png,
            width: w,
            height: h,
        })
    }

    /// 100% 视图下的页面逻辑宽度：按 96 DPI 将 pt 换算为逻辑像素
    pub fn display_width_for(&self, index: usize) -> u32 {
        let (pw, _) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        display_width_for_points(pw)
    }

    /// 高倍缩放时的视口局部渲染：把整页按 page_px_w × page_px_h 的虚拟像素坐标映射，
    /// 只把 (x0, y0) 开始、w × h 大小的可见区域画进一张小位图里。
    /// 这样 4000% 查看某一块内容时，可见区域仍按屏幕物理像素重新光栅化矢量，
    /// 不会受整页 6000px / 36MP 上限影响而被拉伸模糊。
    pub fn render_region_pixels(
        &self,
        index: usize,
        page_px_w: u32,
        page_px_h: u32,
        x0: u32,
        y0: u32,
        w: u32,
        h: u32,
        print_quality: bool,
    ) -> Result<PixelPage, String> {
        if index >= self.pages {
            return Err("页码超出范围".to_string());
        }
        let _guard = lock_pdfium();
        let w = w.max(1);
        let h = h.max(1);
        let raw = raw_pdfium()?;
        let bgra = if let Some(bytes) = self.raw_bytes.as_ref() {
            let mut guard = self
                .crop_mem_doc
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(RawMemDoc::open(raw, bytes.as_slice())?);
            }
            let doc = guard.as_ref().map(|d| d.doc).unwrap_or(std::ptr::null_mut());
            raw_render_region_doc(
                raw,
                doc,
                index,
                page_px_w,
                page_px_h,
                x0,
                y0,
                w,
                h,
                self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0)),
                print_quality,
            )?
        } else {
            let mut guard = self
                .crop_file_doc
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(RawFileDoc::open(raw, &self.path)?);
            }
            let doc = guard.as_ref().map(|d| d.doc).unwrap_or(std::ptr::null_mut());
            raw_render_region_doc(
                raw,
                doc,
                index,
                page_px_w,
                page_px_h,
                x0,
                y0,
                w,
                h,
                self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0)),
                print_quality,
            )?
        };
        Ok(PixelPage {
            bgra,
            width: w,
            height: h,
        })
    }

    /// 单页整页光栅化的最大宽度：不超过 6000px，也不超过 36MP 像素预算
    pub fn max_render_width(&self, index: usize) -> f32 {
        let (pw, ph) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        let ratio = (f64::from(ph) / f64::from(pw.max(1.0))).max(0.05);
        ((36_000_000.0 / ratio).sqrt() as f32).min(6000.0).max(160.0)
    }

    /// 基础排版宽度换算到屏幕物理像素后的默认整页光栅宽度（1:1 / 适应视图都直接用这个宽度）
    pub fn base_pixel_width(&self, index: usize, dpr: f32) -> u32 {
        let base = self.display_width_for(index) as f32;
        (base * dpr.max(1.0))
            .round()
            .clamp(160.0, self.max_render_width(index)) as u32
    }

    /// 按当前显示缩放（相对基础排版尺寸）与系统 DPI 算出的屏幕光栅宽度。
    /// PDF 本身是矢量，放大时用更高分辨率重新调用 PDFium 光栅化，避免把旧位图直接拉大。
    /// 受 36MP 像素预算与 6000px 宽度上限保护，避免超大页面吃光内存。
    pub fn screen_width_for(&self, index: usize, display_scale: f32) -> u32 {
        let base = self.display_width_for(index) as f64;
        let want = (base * f64::from(display_scale.max(0.05))).round();
        want.min(f64::from(self.max_render_width(index))).max(base) as u32
    }

    /// 当前缩放是否已经超过整页高分辨率重光栅化的上限（需要改用视口局部渲染保持清晰）。
    pub fn needs_viewport_crop(&self, index: usize, display_scale: f32) -> bool {
        let base = self.display_width_for(index) as f64;
        let want = base * f64::from(display_scale.max(0.05));
        want > f64::from(self.max_render_width(index)) * 1.02
    }

    /// 屏幕显示用的页面像素尺寸（宽, 高），连续滚动排版和翻页共用
    pub fn display_size_for(&self, index: usize) -> (u32, u32) {
        let (pw, ph) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        let w = self.display_width_for(index);
        let h = ((w as f32) * ph / pw).round().max(1.0) as u32;
        (w, h)
    }

    /// 视图旋转后的基础显示尺寸（宽, 高），90/270 度时交换宽高
    pub fn display_size_for_rot(&self, index: usize, rot: u16) -> (u32, u32) {
        let (w, h) = self.display_size_for(index);
        if rot % 180 == 90 {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// 视图旋转后整页光栅化的最大宽度（旋转后宽度对应原页高度）
    pub fn max_render_width_rot(&self, index: usize, rot: u16) -> f32 {
        let max_w = self.max_render_width(index);
        if rot % 180 == 90 {
            let (pw, ph) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
            max_w * (ph.max(1.0) / pw.max(1.0))
        } else {
            max_w
        }
    }

    /// 旋转后的默认整页光栅宽度（物理像素）
    pub fn base_pixel_width_rot(&self, index: usize, dpr: f32, rot: u16) -> u32 {
        let (w, h) = self.display_size_for_rot(index, rot);
        (w as f32 * dpr.max(1.0))
            .round()
            .clamp(160.0, self.max_render_width_rot(index, rot).max(160.0)) as u32
    }

    /// 旋转后按显示缩放算屏幕光栅宽度
    pub fn screen_width_for_rot(&self, index: usize, display_scale: f32, rot: u16) -> u32 {
        let (bw, _) = self.display_size_for_rot(index, rot);
        let base = bw as f64;
        let want = (base * f64::from(display_scale.max(0.05))).round();
        let max_w = f64::from(self.max_render_width_rot(index, rot).max(160.0));
        want.min(max_w).max(base) as u32
    }

    pub fn needs_viewport_crop_rot(&self, index: usize, display_scale: f32, rot: u16) -> bool {
        let (bw, _) = self.display_size_for_rot(index, rot);
        let want = f64::from(bw) * f64::from(display_scale.max(0.05));
        want > f64::from(self.max_render_width_rot(index, rot)) * 1.02
    }

    /// 整页渲染并按视图方向旋转（顺时针 rot 度），保持矢量重光栅化的清晰度
    pub fn render_page_pixels_rot(
        &self,
        index: usize,
        target_display_width: u32,
        rot: u16,
        print_quality: bool,
    ) -> Result<PixelPage, String> {
        let rot = ((rot % 360) / 90 * 90) as u16;
        if rot == 0 {
            return self.render_page_pixels(index, target_display_width, print_quality);
        }
        let (pw, ph) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        // 90/270 度时，旋转后的宽度来自原页高度：反推未旋转渲染宽度
        let target_orig = if rot % 180 == 90 {
            ((target_display_width as f64) * (pw as f64) / (ph.max(1.0) as f64)).round() as u32
        } else {
            target_display_width
        };
        let base = self.render_page_pixels(index, target_orig.max(MIN_RENDER_WIDTH), print_quality)?;
        let (bgra, w, h) = rotate_bgra(base.bgra, base.width, base.height, rot);
        Ok(PixelPage {
            bgra,
            width: w,
            height: h,
        })
    }

    /// 旋转后的视口局部矢量渲染：page_px_w/h 为旋转后的整页虚拟像素尺寸
    pub fn render_region_pixels_rot(
        &self,
        index: usize,
        page_px_w: u32,
        page_px_h: u32,
        x0: u32,
        y0: u32,
        w: u32,
        h: u32,
        rot: u16,
        print_quality: bool,
    ) -> Result<PixelPage, String> {
        let rot = ((rot % 360) / 90 * 90) as u16;
        // 超高倍局部渲染同样做 2 倍超采样再降采样：只渲染视口大小，
        // 额外显存/耗时可控，同时保证放大后笔画边缘平滑、不出现锯齿。
        let ss = 2u32;
        let (uw, uh, ox, oy, ow, oh) = rotate_region_to_source(
            page_px_w.saturating_mul(ss),
            page_px_h.saturating_mul(ss),
            x0.saturating_mul(ss),
            y0.saturating_mul(ss),
            w.saturating_mul(ss),
            h.saturating_mul(ss),
            rot,
        );
        let base = self.render_region_pixels(index, uw, uh, ox, oy, ow, oh, print_quality)?;
        let (bgra, rw, rh) = rotate_bgra(base.bgra, base.width, base.height, rot);
        let (bgra, rw, rh) = downsample_2x_bgra(bgra, rw, rh);
        Ok(PixelPage {
            bgra,
            width: rw,
            height: rh,
        })
    }

    /// 在全文里搜索关键词（忽略大小写），返回按页码顺序排列的命中及高亮矩形。
    /// 只在后台线程调用（pdfium-render 内部已有串行锁）。
    pub fn search_text(&self, query: &str) -> Vec<SearchHit> {
        let mut hits = Vec::new();
        let needle = query.trim();
        if needle.is_empty() {
            return hits;
        }
        let _guard = lock_pdfium();
        for i in 0..self.pages {
            let Ok(page) = self.doc.pages().get(i as i32) else {
                continue;
            };
            let Ok(text) = page.text() else {
                continue;
            };
            let Ok(search) = text.search(needle, &PdfSearchOptions::new()) else {
                continue;
            };
            let (pw, ph) = self.page_sizes.get(i).copied().unwrap_or((595.0, 842.0));
            let (pw, ph) = (pw.max(1.0), ph.max(1.0));
            while let Some(segs) = search.find_next() {
                let mut rects = Vec::new();
                for seg in segs.iter() {
                    let b = seg.bounds();
                    let l = b.left().value / pw;
                    let r = b.right().value / pw;
                    // PDF 坐标原点在左下，屏幕坐标原点在左上，y 轴翻转
                    let t = 1.0 - b.top().value / ph;
                    let d = 1.0 - b.bottom().value / ph;
                    let x0 = l.min(r).clamp(0.0, 1.0);
                    let x1 = l.max(r).clamp(0.0, 1.0);
                    let y0 = t.min(d).clamp(0.0, 1.0);
                    let y1 = t.max(d).clamp(0.0, 1.0);
                    if x1 - x0 > 0.0005 && y1 - y0 > 0.0005 {
                        rects.push([x0, y0, x1, y1]);
                    }
                }
                if !rects.is_empty() {
                    hits.push(SearchHit { page: i, rects });
                }
                // 极端情况下（单字符高频词）限制结果总数，避免占用过多内存
                if hits.len() >= 2000 {
                    return hits;
                }
            }
        }
        hits
    }

    /// 提取指定页的文本字符及归一化 bbox（供 PDF 文本选择 / 复制）。
    /// 只在后台线程调用（pdfium-render 内部已有串行锁）。
    pub fn page_text_chars(&self, index: usize) -> Vec<TextChar> {
        if index >= self.pages {
            return Vec::new();
        }
        let _guard = lock_pdfium();
        let Ok(page) = self.doc.pages().get(index as i32) else {
            return Vec::new();
        };
        let Ok(text) = page.text() else {
            return Vec::new();
        };
        let (pw, ph) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        let (pw, ph) = (pw.max(1.0), ph.max(1.0));
        let mut out: Vec<TextChar> = Vec::new();
        let mut line = 0usize;
        let mut last_yc: Option<f32> = None;
        let mut last_h = 0.012_f32;
        for ch in text.chars().iter() {
            let Some(c) = ch.unicode_char() else {
                continue;
            };
            if c == '\r' || c == '\n' {
                if c == '\n' {
                    line += 1;
                    last_yc = None;
                }
                continue;
            }
            let Ok(b) = ch.loose_bounds() else {
                continue;
            };
            let x0 = (b.left().value / pw).min(b.right().value / pw);
            let x1 = (b.left().value / pw).max(b.right().value / pw);
            let top = 1.0 - b.top().value / ph;
            let bottom = 1.0 - b.bottom().value / ph;
            let y0 = top.min(bottom);
            let y1 = top.max(bottom);
            let mut x0 = x0.clamp(0.0, 1.0);
            let mut x1 = x1.clamp(0.0, 1.0);
            let y0 = y0.clamp(0.0, 1.0);
            let y1 = y1.clamp(0.0, 1.0);
            if y1 - y0 <= 0.0001 {
                continue;
            }
            if x1 - x0 <= 0.0001 && c.is_whitespace() {
                // 某些 PDF 的空格没有宽度，给可点击/可复制的估算宽度
                x1 = (x0 + (y1 - y0) * 0.3).min(0.999);
            }
            if x1 <= x0 {
                continue;
            }
            let yc = (y0 + y1) * 0.5;
            let h = (y1 - y0).max(0.004);
            if let Some(ly) = last_yc {
                if (yc - ly).abs() > last_h.max(h) * 0.65 {
                    line += 1;
                }
            }
            out.push(TextChar {
                ch: c,
                rect: [x0, y0, x1, y1],
                line,
            });
            last_yc = Some(yc);
            last_h = h;
        }
        out
    }

    /// 页面内嵌文本层按行/分栏合并成文本行，供 OCR 覆盖层直接复用。
    ///
    /// 原生 PDF 的文字位置、字号都是精确的，比任何 OCR 都贴得准；
    /// 只有扫描件（没有文本层）才需要走 OCR 推理。
    /// 返回坐标为未旋转页面的归一化坐标，em 为字号占页高的比例。
    pub fn text_runs(&self, index: usize) -> Vec<TextRun> {
        if index >= self.pages {
            return Vec::new();
        }
        let _guard = lock_pdfium();
        let Ok(page) = self.doc.pages().get(index as i32) else {
            return Vec::new();
        };
        let Ok(text) = page.text() else {
            return Vec::new();
        };
        let (pw, ph) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        let (pw, ph) = (pw.max(1.0), ph.max(1.0));
        struct Raw {
            ch: char,
            x0: f32,
            y0: f32,
            x1: f32,
            y1: f32,
            font: f32,
        }
        let norm = |b: &pdfium_render::prelude::PdfRect| -> [f32; 4] {
            let x0 = (b.left().value / pw).clamp(0.0, 1.0);
            let x1 = (b.right().value / pw).clamp(0.0, 1.0);
            let y0 = (1.0 - b.top().value / ph).clamp(0.0, 1.0);
            let y1 = (1.0 - b.bottom().value / ph).clamp(0.0, 1.0);
            [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
        };
        let mut chars: Vec<Raw> = Vec::new();
        for ch in text.chars().iter() {
            let Some(c) = ch.unicode_char() else {
                continue;
            };
            if c == '\r' || c == '\n' || c == '\u{0}' {
                continue;
            }
            let font_pt = ch.scaled_font_size().value.max(1.0);
            let rect = match ch.tight_bounds().or_else(|_| ch.loose_bounds()) {
                Ok(b) => norm(&b),
                Err(_) => {
                    // 空格等没有可见轮廓的字符：用原点 + 字宽 0.28em 估一个位置
                    let Ok((ox, _)) = ch.origin() else {
                        continue;
                    };
                    let x0 = (ox.value / pw).clamp(0.0, 1.0);
                    let wnorm = (font_pt * 0.28 / pw).max(0.001);
                    [x0, 0.45, (x0 + wnorm).min(1.0), (0.45 + font_pt / ph).min(1.0)]
                }
            };
            if rect[2] - rect[0] < 0.0002 && !c.is_whitespace() {
                continue;
            }
            chars.push(Raw {
                ch: c,
                x0: rect[0],
                y0: rect[1],
                x1: rect[2],
                y1: rect[3],
                font: font_pt / ph,
            });
        }
        if chars.is_empty() {
            return Vec::new();
        }
        chars.sort_by(|a, b| {
            let ay = (a.y0 + a.y1) * 0.5;
            let by = (b.y0 + b.y1) * 0.5;
            ay.partial_cmp(&by)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal))
        });
        // 按纵向中心聚类成行，容差取行内字号的一半
        let mut lines: Vec<(f32, f32, Vec<Raw>)> = Vec::new();
        for c in chars {
            let yc = (c.y0 + c.y1) * 0.5;
            let tol = c.font * 0.5;
            match lines.last_mut() {
                Some((cy, cf, list)) if (yc - *cy).abs() <= tol.max(*cf * 0.5) => {
                    let n = list.len() as f32;
                    *cy = (*cy * n + yc) / (n + 1.0);
                    list.push(c);
                }
                _ => lines.push((yc, c.font, vec![c])),
            }
        }
        let mut out: Vec<TextRun> = Vec::new();
        for (_, _, mut list) in lines {
            list.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
            // 行内字号取非空白字符的最大值：pdfium 会给排版间隙生成 1pt、零宽的“空格”字符，
            // 用它们的字号判断分栏间距会把一行拆得七零八落。
            let line_font = list
                .iter()
                .filter(|c| !c.ch.is_whitespace())
                .map(|c| c.font)
                .fold(0.0f32, f32::max)
                .max(0.004);
            let mut run: Vec<Raw> = Vec::new();
            let mut flush = |run: &mut Vec<Raw>, out: &mut Vec<TextRun>| {
                if run.is_empty() {
                    return;
                }
                // 先量一下这一行「字内间隙」的典型值：等宽/代码字体每个字都带很宽的字侧留白，
                // 用固定阈值会把 "user" 拆成 "u se r"。真实词距通常明显大于字内间隙，
                // 所以拿中位数当基线，按倍数判断。
                let mut gaps: Vec<f32> = Vec::new();
                let mut g_prev: Option<f32> = None;
                for c in run.iter() {
                    if c.ch.is_whitespace() {
                        continue;
                    }
                    if let Some(px1) = g_prev {
                        gaps.push(c.x0 - px1);
                    }
                    g_prev = Some(c.x1);
                }
                let gap_thr = if gaps.len() >= 4 {
                    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let med = gaps[gaps.len() / 2].max(0.0);
                    (med * 1.75).max(line_font * 0.16)
                } else {
                    line_font * 0.22
                };
                let mut text = String::new();
                let mut prev_x1 = 0.0f32;
                let mut prev_ch = ' ';
                let mut saw_space = false;
                let mut x0 = f32::MAX;
                let mut y0 = f32::MAX;
                let mut x1 = f32::MIN;
                let mut y1 = f32::MIN;
                let mut fonts: Vec<f32> = Vec::new();
                for c in run.iter() {
                    if c.ch.is_whitespace() {
                        // 记录“这里有一个空格字符”，但不更新 prev_x1/prev_ch：
                        // 词距要看前后可见字符的实际间隙，空格字符本身可能是 1pt 占位符。
                        saw_space = true;
                        continue;
                    }
                    // 是否补空格：
                    // ① 中文与中文之间、中文标点前后一律不补；
                    // ② 「第1章」「2024年」「10」这类中文/数字紧贴的情况不补；
                    // ③ 中英交界处，真实空格字符或 0.35em 以上的空白才算空格；
                    // ④ 纯西文之间 0.22em 以上才算空格（字距调整会有 0.15em 左右的假间隙）。
                    let gap = c.x0 - prev_x1;
                    let both_cjk = is_cjk(prev_ch) && is_cjk(c.ch);
                    let digit_edge = (is_cjk(prev_ch) && c.ch.is_ascii_digit())
                        || (prev_ch.is_ascii_digit() && is_cjk(c.ch));
                    let digit_pair = prev_ch.is_ascii_digit() && c.ch.is_ascii_digit();
                    // 页码/编号里的「1.1」「3.9」不能拆成「1 . 1」
                    let num_dot = (prev_ch.is_ascii_digit() && c.ch == '.')
                        || (prev_ch == '.' && c.ch.is_ascii_digit());
                    let punct_edge = is_cjk_punct(prev_ch) || is_cjk_punct(c.ch);
                    // 代码里的 `.` `(` `)` 等符号两侧不该有空格：「User.query」「first()」
                    let ascii_tight = matches!(c.ch, '.' | ',' | ':' | ';' | ')' | ']' | '}')
                        || matches!(prev_ch, '(' | '[' | '{')
                        // 英文里句号后面不会紧跟小写字母，这里基本是「Movie.query」这类成员访问
                        || (prev_ch == '.' && (c.ch.is_ascii_lowercase() || c.ch.is_ascii_digit()))
                        || (prev_ch == '\'' && gap < line_font * 0.2)
                        // 「}}'s」「x' y」：右括号/引号紧跟撇号、撇号紧跟字母时都不该断
                        || (matches!(prev_ch, '}' | ')' | ']') && matches!(c.ch, '\'' | '"'))
                        || (prev_ch == '\'' && c.ch.is_ascii_alphanumeric());
                    let ascii_word = prev_ch.is_ascii_alphanumeric() && c.ch.is_ascii_alphanumeric();
                    let need_space = if both_cjk
                        || digit_edge
                        || digit_pair
                        || num_dot
                        || punct_edge
                        || ascii_tight
                    {
                        false
                    } else if ascii_word {
                        // 同一个西文单词内部：pdfium 的字距调整会插入 1pt 的「空格」占位符，
                        // 直接当真空格会把「Flask」切成「F lask」。真正的词间空格至少 0.18em；
                        // 例外是小写接大写（Flask Web），排版上这里必然是词边界。
                        if saw_space && prev_ch.is_ascii_lowercase() && c.ch.is_ascii_uppercase() {
                            true
                        } else {
                            gap > gap_thr.max(line_font * 0.18)
                        }
                    } else if saw_space && gap > line_font * 0.12 {
                        true
                    } else if is_cjk(prev_ch) || is_cjk(c.ch) {
                        gap > line_font * 0.35
                    } else if saw_space {
                        gap > gap_thr
                    } else {
                        // 两端都不是空格字符：引号、斜杠这类窄字形在字身框里本就靠边，
                        // 用墨迹包围盒算出来的「间隙」能被放大到 0.4em 以上（'index.html' 就会
                        // 变成 'index.html '）。真空格在 pdfium 里几乎都会带一个空白字符，
                        // 只有缺口特别大（> 0.6em）才当作无空白字符的宽间距处理。
                        gap > line_font * 0.6
                    };
                    if need_space && !text.is_empty() && !text.ends_with(' ') {
                        text.push(' ');
                    }
                    text.push(c.ch);
                    fonts.push(c.font);
                    x0 = x0.min(c.x0);
                    y0 = y0.min(c.y0);
                    x1 = x1.max(c.x1);
                    y1 = y1.max(c.y1);
                    prev_x1 = c.x1;
                    prev_ch = c.ch;
                    saw_space = false;
                }
                let text = text.trim().to_string();
                // 整页大小的文本框通常是图片替代描述，不适合覆盖渲染
                let ok = !text.is_empty()
                    && x0 < x1
                    && y0 < y1
                    && !(x1 - x0 > 0.92 && y1 - y0 > 0.35);
                if ok {
                    fonts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let em = fonts
                        .get(fonts.len() / 2)
                        .copied()
                        .unwrap_or((y1 - y0).max(0.004));
                    out.push(TextRun {
                        text,
                        rect: [x0, y0, x1, y1],
                        em,
                    });
                }
                run.clear();
            };
            for c in list {
                if let Some(prev) = run.last() {
                    let gap = c.x0 - prev.x1;
                    if gap > line_font * 1.6 {
                        flush(&mut run, &mut out);
                    }
                }
                run.push(c);
            }
            flush(&mut run, &mut out);
        }
        out
    }

    /// 打印用的光栅宽度（按 150 DPI）
    pub fn print_width_for(&self, index: usize) -> u32 {
        let (pw, _) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        ((pw / 72.0 * 150.0).round() as u32).clamp(600, 3600)
    }

    /// OCR 用的光栅宽度：按 260 DPI 换算（10pt 正文约 36px 高），并限制在合理像素预算内
    pub fn ocr_width_for(&self, index: usize) -> u32 {
        let (pw, _) = self.page_sizes.get(index).copied().unwrap_or((595.0, 842.0));
        ((pw / 72.0 * 260.0).round() as u32).clamp(1600, 3400)
    }
}

/// 资源管理器缩略图：只加载文档和第一页，不解析全书页尺寸/大纲，保证大 PDF 也能快速出图
pub fn render_thumbnail(path: &Path, max_px: u32) -> Result<image::RgbaImage, String> {
    let _guard = lock_pdfium();
    let pdfium = pdfium()?;
    let doc = pdfium
        .load_pdf_from_file(path, None)
        .map_err(|e| format!("打开 PDF 失败：{e}"))?;
    let page = doc
        .pages()
        .get(0)
        .map_err(|e| format!("读取 PDF 第一页失败：{e}"))?;
    let pw = page.width().value.max(1.0);
    let ph = page.height().value.max(1.0);
    let max_px = max_px.clamp(32, 2048) as f32;
    let scale = max_px / pw.max(ph).max(1.0);
    let tw = ((pw * scale).round() as i32).clamp(1, max_px as i32);
    let th = ((ph * scale).round() as i32).clamp(1, max_px as i32);
    let config = PdfRenderConfig::new()
        .set_target_size(tw, th)
        .set_clear_color(PdfColor::WHITE)
        .use_print_quality(true)
        .render_annotations(true);
    let bitmap = page
        .render_with_config(&config)
        .map_err(|e| format!("渲染 PDF 缩略图失败：{e}"))?;
    let w = bitmap.width() as u32;
    let h = bitmap.height() as u32;
    let rgba = bitmap.as_rgba_bytes();
    image::RgbaImage::from_raw(w, h, rgba)
        .ok_or_else(|| "PDF 缩略图像素数据尺寸不匹配".to_string())
}

/// 把 PNG 字节解码成 RGBA 像素，供打印模块使用
pub fn decode_png_rgba(png: &[u8]) -> Result<image::RgbaImage, String> {
    let mut reader = image::ImageReader::new(Cursor::new(png))
        .with_guessed_format()
        .map_err(|e| format!("解析打印图像失败：{e}"))?;
    reader.set_format(image::ImageFormat::Png);
    reader
        .decode()
        .map(|d| d.to_rgba8())
        .map_err(|e| format!("解码打印图像失败：{e}"))
}
