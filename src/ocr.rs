//! OCR 模型插件与文字识别。
//!
//! 软件本体不内置模型权重：模型以独立插件包的形式按需下载到
//! `%APPDATA%\Velo\ocr-models\<id>\`（det.rten / rec.rten / dict.txt）。
//! 推理引擎采用纯 Rust 的 RustO + RTen，不需要额外分发 ONNX Runtime 等原生运行库。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub struct ModelPack {
    pub id: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub size_label: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
}

/// 可下载的 OCR 模型插件（PP-OCRv6，由 RustO 官方 npm 包分发）
pub const MODELS: &[ModelPack] = &[
    ModelPack {
        id: "ppocrv6-tiny",
        name: "PP-OCRv6 轻量版",
        desc: "体积小、启动快，适合日常文档与截图识别",
        size_label: "5.5 MB",
        url: "https://registry.npmjs.org/@rustors/model-ppocrv6-tiny/-/model-ppocrv6-tiny-0.3.2.tgz",
        sha256: "0b35c29f09b7437ac16d7b0858e25d945b89e16f2b3b078b167ae32a51e5a796",
    },
    ModelPack {
        id: "ppocrv6-small",
        name: "PP-OCRv6 均衡版",
        desc: "精度更高，适合小字号、复杂排版与低清扫描件",
        size_label: "25.3 MB",
        url: "https://registry.npmjs.org/@rustors/model-ppocrv6-small/-/model-ppocrv6-small-0.3.2.tgz",
        sha256: "9804647e831670e993773111dae8278aa102615c5185b02c56644bfcb8dfc378",
    },
];

#[derive(Clone, Debug)]
pub struct OcrLine {
    pub text: String,
    pub score: f32,
    /// 文字框在 OCR 渲染图（旋转后）中的归一化坐标（已贴合墨迹，用于覆盖原文字）
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    /// 估计字号（em 高度占整幅图高度的比例），0 表示未能估计
    pub em: f32,
    /// 从文字框周边采样的背景色 / 前景色（RGB）
    pub bg: [u8; 3],
    pub fg: [u8; 3],
}

#[derive(Clone, Debug)]
pub struct OcrResult {
    pub lines: Vec<OcrLine>,
    pub text: String,
    pub elapsed_ms: u128,
    pub model_name: String,
}

pub fn find_model(id: &str) -> Option<&'static ModelPack> {
    MODELS.iter().find(|m| m.id == id)
}

fn appdata_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Velo")
}

pub fn models_root() -> PathBuf {
    appdata_dir().join("ocr-models")
}

pub fn model_dir(id: &str) -> PathBuf {
    models_root().join(id)
}

fn active_file() -> PathBuf {
    appdata_dir().join("ocr.txt")
}

/// 判断模型文件是否完整存在
pub fn is_installed(id: &str) -> bool {
    let dir = model_dir(id);
    ["det.rten", "rec.rten", "dict.txt"].iter().all(|f| {
        dir.join(f)
            .metadata()
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    })
}

/// 当前启用的模型：优先读配置；配置缺失/失效时退回已安装的第一个模型
pub fn active_model() -> Option<String> {
    if let Ok(text) = std::fs::read_to_string(active_file()) {
        for line in text.lines() {
            if let Some(id) = line.trim().strip_prefix("active=") {
                if find_model(id).is_some() && is_installed(id) {
                    return Some(id.to_string());
                }
            }
        }
    }
    MODELS
        .iter()
        .find(|m| is_installed(m.id))
        .map(|m| m.id.to_string())
}

pub fn set_active(id: &str) -> Result<(), String> {
    if !is_installed(id) {
        return Err("模型尚未安装".to_string());
    }
    let dir = appdata_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法写入配置目录：{e}"))?;
    std::fs::write(active_file(), format!("active={id}\n"))
        .map_err(|e| format!("保存 OCR 模型设置失败：{e}"))
}

/// 删除模型插件目录
pub fn remove_model(id: &str) -> Result<(), String> {
    let dir = model_dir(id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("删除模型失败：{e}"))?;
    }
    if let Ok(text) = std::fs::read_to_string(active_file()) {
        if text.lines().any(|l| l.trim() == format!("active={id}")) {
            let _ = std::fs::remove_file(active_file());
        }
    }
    Ok(())
}

fn model_paths(id: &str) -> Option<(PathBuf, PathBuf, PathBuf)> {
    if !is_installed(id) {
        return None;
    }
    let dir = model_dir(id);
    Some((
        dir.join("det.rten"),
        dir.join("rec.rten"),
        dir.join("dict.txt"),
    ))
}

/// 下载并安装模型插件包（npm .tgz），完成后自动设为当前模型。
pub fn download_model(
    id: &str,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<(), String> {
    let pack = find_model(id).ok_or_else(|| "未知的 OCR 模型".to_string())?;
    let root = models_root();
    std::fs::create_dir_all(&root).map_err(|e| format!("无法创建模型目录：{e}"))?;
    let part = root.join(format!("{id}.tgz.part"));
    let tmp = root.join(format!("{id}.tmp"));
    let _ = std::fs::remove_file(&part);
    let _ = std::fs::remove_dir_all(&tmp);

    let dl = crate::update::download_url_to_file(
        pack.url,
        &part,
        pack.sha256,
        cancel,
        |downloaded, total| on_progress(downloaded, total),
    );
    if let Err(e) = dl {
        let _ = std::fs::remove_file(&part);
        return Err(e.to_string());
    }

    let extract_res = extract_archive(&part, &tmp);
    let _ = std::fs::remove_file(&part);
    if let Err(e) = extract_res {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let dir = model_dir(id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| {
            let _ = std::fs::remove_dir_all(&tmp);
            format!("替换旧模型失败：{e}")
        })?;
    }
    if let Err(e) = std::fs::rename(&tmp, &dir) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!("安装模型失败：{e}"));
    }
    if !is_installed(id) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err("模型包不完整，缺少 det.rten / rec.rten / dict.txt".to_string());
    }
    set_active(id)?;
    Ok(())
}

/// 从 tar.gz 中只解出 models/{det.rten, rec.rten, dict.txt}
fn extract_archive(archive: &Path, out_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("无法创建模型临时目录：{e}"))?;
    let file = std::fs::File::open(archive).map_err(|e| format!("打开模型包失败：{e}"))?;
    let mut gz = flate2::read::GzDecoder::new(std::io::BufReader::new(file));
    let mut header = [0u8; 512];
    loop {
        if let Err(e) = gz.read_exact(&mut header) {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                break;
            }
            return Err(format!("解压模型包失败：{e}"));
        }
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let name_end = header[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let raw_name = String::from_utf8_lossy(&header[..name_end]).to_string();
        let file_name = raw_name.rsplit('/').next().unwrap_or("").to_string();
        let size_field = String::from_utf8_lossy(&header[124..136]);
        let size = usize::from_str_radix(size_field.trim_matches(|c: char| c == '\0' || c == ' '), 8)
            .map_err(|_| "模型包格式异常".to_string())?;
        let type_flag = header[156];
        let padded = (size + 511) / 512 * 512;
        let keep = matches!(file_name.as_str(), "det.rten" | "rec.rten" | "dict.txt")
            && (type_flag == b'0' || type_flag == 0);
        if keep {
            let mut data = vec![0u8; size];
            gz.read_exact(&mut data)
                .map_err(|e| format!("解压模型文件失败：{e}"))?;
            std::fs::write(out_dir.join(&file_name), &data)
                .map_err(|e| format!("写入模型文件失败：{e}"))?;
            let skip = padded - size;
            if skip > 0 {
                let mut remaining = skip;
                let mut buf = [0u8; 512];
                while remaining > 0 {
                    let n = remaining.min(buf.len());
                    gz.read_exact(&mut buf[..n])
                        .map_err(|e| format!("解压模型包失败：{e}"))?;
                    remaining -= n;
                }
            }
        } else {
            let mut remaining = padded;
            let mut buf = [0u8; 4096];
            while remaining > 0 {
                let n = remaining.min(buf.len());
                gz.read_exact(&mut buf[..n])
                    .map_err(|e| format!("解压模型包失败：{e}"))?;
                remaining -= n;
            }
        }
    }
    Ok(())
}

fn median_u8(values: &mut [u8]) -> u8 {
    if values.is_empty() {
        return 255;
    }
    values.sort_unstable();
    values[values.len() / 2]
}

/// 采样文字框外围的背景色（中位数，抗文字笔画干扰）和框内文字的前景色。
fn sample_box_colors(
    rgb: &[u8],
    w: u32,
    h: u32,
    ex0: f32,
    ey0: f32,
    ex1: f32,
    ey1: f32,
    ix0: f32,
    iy0: f32,
    ix1: f32,
    iy1: f32,
) -> ([u8; 3], [u8; 3]) {
    let w = w as i32;
    let h = h as i32;
    let clamp_x = |v: f32| v.round().clamp(0.0, (w - 1).max(0) as f32) as i32;
    let clamp_y = |v: f32| v.round().clamp(0.0, (h - 1).max(0) as f32) as i32;
    let (ax0, ay0, ax1, ay1) = (clamp_x(ex0), clamp_y(ey0), clamp_x(ex1), clamp_y(ey1));
    let (bx0, by0, bx1, by1) = (clamp_x(ix0), clamp_y(iy0), clamp_x(ix1), clamp_y(iy1));
    let pixel = |x: i32, y: i32| -> [u8; 3] {
        let idx = (y as usize * w as usize + x as usize) * 3;
        [rgb[idx], rgb[idx + 1], rgb[idx + 2]]
    };
    // 背景：外扩框减去原文字框，只取文字周边一圈像素
    let mut rs = Vec::new();
    let mut gs = Vec::new();
    let mut bs = Vec::new();
    let ring_w = (ax1 - ax0 + 1).max(1);
    let ring_h = (ay1 - ay0 + 1).max(1);
    let step_bg = (((ring_w * ring_h) as usize / 4000).max(1) as f64).sqrt().ceil() as i32;
    let step_bg = step_bg.max(1);
    let mut y = ay0;
    while y <= ay1 {
        let mut x = ax0;
        while x <= ax1 {
            let inside = x >= bx0 && x <= bx1 && y >= by0 && y <= by1;
            if !inside {
                let p = pixel(x, y);
                rs.push(p[0]);
                gs.push(p[1]);
                bs.push(p[2]);
            }
            x += step_bg;
        }
        y += step_bg;
    }
    let mut bg = if rs.is_empty() {
        // 退化情况：直接取框内中位数
        let mut ir = Vec::new();
        let mut ig = Vec::new();
        let mut ib = Vec::new();
        let inner_w = (bx1 - bx0 + 1).max(1);
        let inner_h = (by1 - by0 + 1).max(1);
        let step = ((((inner_w * inner_h) as f64) / 4000.0).max(1.0).sqrt().ceil() as i32).max(1);
        let mut yy = by0;
        while yy <= by1 {
            let mut xx = bx0;
            while xx <= bx1 {
                let p = pixel(xx, yy);
                ir.push(p[0]);
                ig.push(p[1]);
                ib.push(p[2]);
                xx += step;
            }
            yy += step;
        }
        [
            median_u8(&mut ir),
            median_u8(&mut ig),
            median_u8(&mut ib),
        ]
    } else {
        [
            median_u8(&mut rs),
            median_u8(&mut gs),
            median_u8(&mut bs),
        ]
    };
    // 前景：框内与背景色差异最大的那部分像素的平均色（通常是文字笔画）
    let inner_w = (bx1 - bx0 + 1).max(1);
    let inner_h = (by1 - by0 + 1).max(1);
    let step_fg = ((((inner_w * inner_h) as f64) / 3000.0).max(1.0).sqrt().ceil() as i32).max(1);
    let mut samples: Vec<(i32, [u8; 3])> = Vec::new();
    let mut yy = by0;
    while yy <= by1 {
        let mut xx = bx0;
        while xx <= bx1 {
            let p = pixel(xx, yy);
            let d = (p[0] as i32 - bg[0] as i32).pow(2)
                + (p[1] as i32 - bg[1] as i32).pow(2)
                + (p[2] as i32 - bg[2] as i32).pow(2);
            samples.push((d, p));
            xx += step_fg;
        }
        yy += step_fg;
    }
    samples.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let take = (samples.len() / 6).clamp(1, 80);
    let mut fr = 0u32;
    let mut fg_c = 0u32;
    let mut fb = 0u32;
    let mut n = 0u32;
    let mut max_d = 0i32;
    for (d, p) in samples.iter().take(take) {
        fr += p[0] as u32;
        fg_c += p[1] as u32;
        fb += p[2] as u32;
        n += 1;
        max_d = max_d.max(*d);
    }
    let mut fg = if n > 0 {
        [
            (fr / n) as u8,
            (fg_c / n) as u8,
            (fb / n) as u8,
        ]
    } else {
        [20, 20, 20]
    };
    // 框内几乎没有对比度（空白/纯色）时给一个可读的默认前景色
    if max_d < 45 * 45 {
        let lum = (bg[0] as u32 * 299 + bg[1] as u32 * 587 + bg[2] as u32 * 114) / 1000;
        fg = if lum > 140 { [24, 24, 24] } else { [245, 245, 245] };
    }
    // 纯白页面的背景采样偶尔会带一点点灰，归一到纯白更干净；
    // 阈值必须卡在「接近纯白」这一档，否则代码块这类 #F7F7F7 的浅灰底会被抬白，
    // 覆盖块就成了浅底上的一条条白色带子。
    if bg[0] >= 252 && bg[1] >= 252 && bg[2] >= 252 {
        bg = [255, 255, 255];
    }
    (bg, fg)
}

/// 墨迹分析结果：贴合文字笔画的包围盒 + 前景色 + 行投影
struct InkInfo {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    fg: [u8; 3],
    rows: Vec<u32>,
    row_min: u32,
    base_y: i32,
}

/// 只取文字框外围一圈像素的中位数作为背景色，避免被笔画和相邻图形带偏
fn ring_bg(rgb: &[u8], w: u32, h: u32, b: [f32; 4], pad: f32) -> [u8; 3] {
    let w_i = w as i32;
    let h_i = h as i32;
    let cx = |v: f32| v.round().clamp(0.0, (w_i - 1).max(0) as f32) as i32;
    let cy = |v: f32| v.round().clamp(0.0, (h_i - 1).max(0) as f32) as i32;
    let (ax0, ay0) = (cx(b[0] - pad), cy(b[1] - pad));
    let (ax1, ay1) = (cx(b[2] + pad), cy(b[3] + pad));
    let (ix0, iy0) = (cx(b[0]), cy(b[1]));
    let (ix1, iy1) = (cx(b[2]), cy(b[3]));
    let mut rs = Vec::new();
    let mut gs = Vec::new();
    let mut bs = Vec::new();
    let area = ((ax1 - ax0 + 1) * (ay1 - ay0 + 1)).max(1) as usize;
    let step = (((area as f64) / 4000.0).max(1.0).sqrt().ceil() as i32).max(1);
    let mut y = ay0;
    while y <= ay1 {
        let mut x = ax0;
        while x <= ax1 {
            let inside = x >= ix0 && x <= ix1 && y >= iy0 && y <= iy1;
            if !inside {
                let idx = (y as usize * w as usize + x as usize) * 3;
                rs.push(rgb[idx]);
                gs.push(rgb[idx + 1]);
                bs.push(rgb[idx + 2]);
            }
            x += step;
        }
        y += step;
    }
    if rs.is_empty() {
        return [255, 255, 255];
    }
    let bg = [median_u8(&mut rs), median_u8(&mut gs), median_u8(&mut bs)];
    if bg[0] >= 252 && bg[1] >= 252 && bg[2] >= 252 {
        [255, 255, 255]
    } else {
        bg
    }
}

/// 在检测框内做墨迹分析：按与背景色的差异自适应取阈值，得到真正覆盖笔画的包围盒。
/// 检测模型输出的框经过 unclip 外扩，直接用会把覆盖块画得又大又偏；
/// 这里按行/列投影把上下左右的空白裁掉，同时统计每行墨迹量供多行拆分使用。
fn ink_in_box(
    rgb: &[u8],
    w: u32,
    h: u32,
    b: [f32; 4],
    bg: [u8; 3],
) -> Option<InkInfo> {
    ink_in_box_ex(rgb, w, h, b, bg, false)
}

/// `sensitive=true` 时行/列投影只要有 1 个墨迹像素就算数。
/// 用于把已知文本框吸附到真实笔画上：字头的细尖往往只有一两个像素，
/// 用默认的行阈值会被裁掉，覆盖块就会在字顶留一道残影。
fn ink_in_box_ex(
    rgb: &[u8],
    w: u32,
    h: u32,
    b: [f32; 4],
    bg: [u8; 3],
    sensitive: bool,
) -> Option<InkInfo> {
    let w_i = w as i32;
    let h_i = h as i32;
    let x0 = b[0].floor().clamp(0.0, (w_i - 1).max(0) as f32) as i32;
    let y0 = b[1].floor().clamp(0.0, (h_i - 1).max(0) as f32) as i32;
    let x1 = b[2].ceil().clamp(0.0, (w_i - 1).max(0) as f32) as i32;
    let y1 = b[3].ceil().clamp(0.0, (h_i - 1).max(0) as f32) as i32;
    let bw = (x1 - x0 + 1) as usize;
    let bh = (y1 - y0 + 1) as usize;
    if bw < 4 || bh < 4 {
        return None;
    }
    // 第一遍：与背景色的通道最大差 + 直方图
    let mut dist = vec![0u8; bw * bh];
    let mut hist = [0u32; 256];
    for yy in 0..bh {
        let row = (y0 as usize + yy) * w as usize;
        for xx in 0..bw {
            let idx = (row + x0 as usize + xx) * 3;
            let d = (rgb[idx] as i32 - bg[0] as i32)
                .abs()
                .max((rgb[idx + 1] as i32 - bg[1] as i32).abs())
                .max((rgb[idx + 2] as i32 - bg[2] as i32).abs())
                .min(255) as u8;
            dist[yy * bw + xx] = d;
            hist[d as usize] += 1;
        }
    }
    let total = (bw * bh) as u32;
    let mut acc = 0u32;
    let mut p50: Option<usize> = None;
    let mut p98: Option<usize> = None;
    for (d, count) in hist.iter().enumerate() {
        acc += *count;
        if p50.is_none() && acc * 2 >= total {
            p50 = Some(d);
        }
        if p98.is_none() && acc * 50 >= total * 49 {
            p98 = Some(d);
        }
    }
    let p50 = p50.unwrap_or(0);
    let p98 = p98.unwrap_or(0);
    if p98 < 26 {
        // 框内几乎没有对比度：空白或纯色图像块
        return None;
    }
    // 阈值取「背景噪声分位 + 少量对比度」，宁可多算一点墨迹：
    // 同一行里常混有浅灰注释/彩色文字，阈值太高会把后半行裁掉，覆盖框随之变窄。
    // 吸附模式（sensitive）要连字头顶端那一两个抗锯齿像素一起收进来，阈值再压低一档。
    let thr = if sensitive {
        (p50 as f32 + ((p98 - p50) as f32 * 0.10).max(10.0)).clamp(10.0, 80.0) as u8
    } else {
        ((p50 as f32 + ((p98 - p50) as f32 * 0.20).max(18.0)) as u8).clamp(22, 96)
    };
    // 第二遍：行/列投影与前景色
    let mut rows = vec![0u32; bh];
    let mut cols = vec![0u32; bw];
    let row_min = if sensitive {
        1
    } else {
        ((bw as f32 * 0.008).ceil() as u32).clamp(1, 8)
    };
    let col_min = if sensitive {
        1
    } else {
        ((bh as f32 * 0.012).ceil() as u32).clamp(1, 8)
    };
    let strong = thr.max((p98 as f32 * 0.6) as u8);
    let mut fg = [0u64; 3];
    let mut fg_n = 0u64;
    let mut ink_n = 0u32;
    for yy in 0..bh {
        for xx in 0..bw {
            let d = dist[yy * bw + xx];
            if d <= thr {
                continue;
            }
            ink_n += 1;
            rows[yy] += 1;
            cols[xx] += 1;
            if d >= strong {
                let idx = ((y0 as usize + yy) * w as usize + x0 as usize + xx) * 3;
                fg[0] += rgb[idx] as u64;
                fg[1] += rgb[idx + 1] as u64;
                fg[2] += rgb[idx + 2] as u64;
                fg_n += 1;
            }
        }
    }
    if ink_n < 8 {
        return None;
    }
    let first_row = rows.iter().position(|c| *c >= row_min)?;
    let last_row = rows.iter().rposition(|c| *c >= row_min)?;
    let first_col = cols.iter().position(|c| *c >= col_min)?;
    let last_col = cols.iter().rposition(|c| *c >= col_min)?;
    let fg = if fg_n > 0 {
        [
            (fg[0] / fg_n) as u8,
            (fg[1] / fg_n) as u8,
            (fg[2] / fg_n) as u8,
        ]
    } else {
        let lum = (bg[0] as u32 * 299 + bg[1] as u32 * 587 + bg[2] as u32 * 114) / 1000;
        if lum > 140 { [24, 24, 24] } else { [245, 245, 245] }
    };
    Some(InkInfo {
        x0: (x0 + first_col as i32) as f32,
        y0: (y0 + first_row as i32) as f32,
        x1: (x0 + last_col as i32) as f32,
        y1: (y0 + last_row as i32) as f32,
        fg,
        rows,
        row_min,
        base_y: y0,
    })
}

/// 单行墨迹里若夹着明显的空白横带（检测框把两行合并了），按横带拆成多行
fn ink_bands(info: &InkInfo) -> Vec<(f32, f32)> {
    let ink_h = (info.y1 - info.y0 + 1.0).max(1.0);
    let min_gap = (ink_h * 0.16).max(2.0);
    let mut bands = Vec::new();
    // 以空白带为界收集连续墨迹段
    let mut cur: Option<(usize, usize)> = None;
    let mut blank_run = 0usize;
    for (i, count) in info.rows.iter().enumerate() {
        if *count < info.row_min {
            if let Some((s, e)) = cur {
                if blank_run as f32 >= min_gap {
                    bands.push((s, e));
                    cur = None;
                    blank_run = 0;
                } else {
                    cur = Some((s, e));
                }
            }
            if cur.is_some() {
                blank_run += 1;
            }
        } else {
            let s = match cur {
                Some((s, _)) => s,
                None => i,
            };
            cur = Some((s, i));
            blank_run = 0;
        }
    }
    if let Some((s, e)) = cur {
        bands.push((s, e));
    }
    bands
        .into_iter()
        .filter(|(s, e)| e >= s && (e - s + 1) as f32 >= ink_h * 0.18)
        .map(|(s, e)| {
            (
                (info.base_y + s as i32) as f32,
                (info.base_y + e as i32) as f32,
            )
        })
        .collect()
}

/// CJK 字符在行内的占比，用来估计墨迹高度与字号的比例关系
fn cjk_ratio(text: &str) -> f32 {
    let mut cjk = 0usize;
    let mut latin = 0usize;
    for c in text.chars() {
        if c.is_whitespace() {
            continue;
        }
        let u = c as u32;
        if (0x3040..=0x30ff).contains(&u)
            || (0x3400..=0x4dbf).contains(&u)
            || (0x4e00..=0x9fff).contains(&u)
            || (0xf900..=0xfaff).contains(&u)
            || (0xac00..=0xd7af).contains(&u)
        {
            cjk += 1;
        } else if c.is_alphanumeric() {
            latin += 1;
        }
    }
    let total = cjk + latin;
    if total == 0 {
        0.0
    } else {
        cjk as f32 / total as f32
    }
}

/// 由墨迹高度反推字号（em）：CJK 字身约占 0.86 em，拉丁有降部约 0.93 em、无降部约 0.72 em
fn em_from_ink(text: &str, ink_h: f32) -> f32 {
    let cjk = cjk_ratio(text);
    let has_desc = text
        .chars()
        .any(|c| "gjpqyQJ,;()[]{}|/\\@%&".contains(c));
    // 拉丁字体（尤其 Courier New 一类）字身比 CJK 小不少，按有无降部分两档估计
    let latin = if has_desc { 0.86 } else { 0.68 };
    let ratio = (0.86 * cjk + latin * (1.0 - cjk)).clamp(0.55, 0.95);
    (ink_h / ratio).max(1.0)
}

/// 像素坐标的行框（内部结构，归一化后交给覆盖层）
struct PixelLine {
    text: String,
    score: f32,
    b: [f32; 4],
    em: f32,
    bg: [u8; 3],
    fg: [u8; 3],
}

fn build_pixel_lines(
    rgb: &[u8],
    w: u32,
    h: u32,
    items: Vec<rusto::TextResult>,
) -> Vec<PixelLine> {
    let wf = w as f32;
    let hf = h as f32;
    let mut out: Vec<PixelLine> = Vec::new();
    for it in items {
        let mut text = it.text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        let mut minx = f32::MAX;
        let mut miny = f32::MAX;
        let mut maxx = f32::MIN;
        let mut maxy = f32::MIN;
        for (px_, py_) in it.box_points.iter() {
            if px_.is_finite() && py_.is_finite() {
                minx = minx.min(*px_);
                miny = miny.min(*py_);
                maxx = maxx.max(*px_);
                maxy = maxy.max(*py_);
            }
        }
        if !(maxx > minx && maxy > miny) {
            out.push(PixelLine {
                text,
                score: it.score,
                b: [0.0, 0.0, 0.0, 0.0],
                em: 0.0,
                bg: [255, 255, 255],
                fg: [20, 20, 20],
            });
            continue;
        }
        let det = [
            minx.max(0.0),
            miny.max(0.0),
            maxx.min(wf),
            maxy.min(hf),
        ];
        let det_h = (det[3] - det[1]).max(1.0);
        let bg = ring_bg(rgb, w, h, det, (det_h * 0.22).max(1.5));
        match ink_in_box(rgb, w, h, det, bg) {
            Some(info) => {
                let text_lines: Vec<String> = if text.contains('\n') {
                    text.lines()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                } else {
                    vec![text.clone()]
                };
                let bands = ink_bands(&info);
                let mut spans: Vec<([f32; 4], String)> = Vec::new();
                if text_lines.len() > 1 && bands.len() == text_lines.len() {
                    for (i, (by0, by1)) in bands.iter().enumerate() {
                        spans.push(([info.x0, *by0, info.x1, *by1], text_lines[i].clone()));
                    }
                } else {
                    spans.push((
                        [info.x0, info.y0, info.x1, info.y1],
                        text_lines.join(" "),
                    ));
                }
                for (b, t) in spans {
                    let ih = (b[3] - b[1]).max(1.0);
                    let pad_x = (ih * 0.07).max(1.0);
                    let pad_y = (ih * 0.05).max(0.8);
                    let rect = [
                        (b[0] - pad_x).max(0.0),
                        (b[1] - pad_y).max(0.0),
                        (b[2] + pad_x).min(wf),
                        (b[3] + pad_y).min(hf),
                    ];
                    // 墨迹框含 1px 左右的抗锯齿光晕，扣掉后再换算字号，避免整体偏大
                    let em = em_from_ink(&t, (ih - 1.6).max(1.0)) / hf;
                    out.push(PixelLine {
                        text: t,
                        score: it.score,
                        b: rect,
                        em,
                        bg,
                        fg: info.fg,
                    });
                }
                continue;
            }
            None => {
                // 墨迹分析失败（纯色块/极低对比度）：退回检测框，并给一个温和的字号估计
                let ih = det_h;
                let pad_x = (ih * 0.12).max(2.0);
                let pad_y = (ih * 0.18).max(1.5);
                let rect = [
                    (det[0] - pad_x).max(0.0),
                    (det[1] - pad_y).max(0.0),
                    (det[2] + pad_x).min(wf),
                    (det[3] + pad_y).min(hf),
                ];
                let (bg2, fg2) = sample_box_colors(
                    rgb, w, h, rect[0], rect[1], rect[2], rect[3], det[0], det[1], det[2], det[3],
                );
                out.push(PixelLine {
                    text,
                    score: it.score,
                    b: rect,
                    em: em_from_ink("", ih) / hf,
                    bg: bg2,
                    fg: fg2,
                });
                continue;
            }
        }
    }
    // 去重：同文本且高度重叠的框只保留一个
    let mut keep: Vec<PixelLine> = Vec::with_capacity(out.len());
    for line in out.into_iter() {
        let dup = keep.iter().any(|k| {
            if k.text != line.text || k.b[2] <= k.b[0] {
                return false;
            }
            let ix = (k.b[2].min(line.b[2]) - k.b[0].max(line.b[0])).max(0.0);
            let iy = (k.b[3].min(line.b[3]) - k.b[1].max(line.b[1])).max(0.0);
            let inter = ix * iy;
            let a1 = (k.b[2] - k.b[0]) * (k.b[3] - k.b[1]);
            let a2 = (line.b[2] - line.b[0]) * (line.b[3] - line.b[1]);
            inter > a1.min(a2) * 0.72
        });
        if !dup {
            keep.push(line);
        }
    }
    keep
}

/// OCR 推理参数：以「小字号文档」为目标调参
#[derive(Clone, Copy, Debug)]
pub struct OcrTuning {
    /// 检测前允许的最大边长。RustO 默认 2000，高分辨率页面会被缩小，小字直接被糊掉
    pub max_side_len: f32,
    /// 检测输入短边下限：短边不足时先放大再检测
    pub det_limit_side_len: i32,
    /// 检测框外扩比例：越小框越贴字，太大则覆盖块压到邻近内容
    pub det_unclip_ratio: f32,
    /// 文本置信度过滤
    pub text_score: f32,
}

impl Default for OcrTuning {
    fn default() -> Self {
        Self {
            max_side_len: 3200.0,
            det_limit_side_len: 960,
            det_unclip_ratio: 1.7,
            text_score: 0.35,
        }
    }
}

/// 给已知的文本框（例如 PDF 内嵌文本层）采样背景色/前景色。
/// boxes 为归一化坐标；返回顺序与输入一致。
pub fn sample_colors_for_boxes(
    rgb: &[u8],
    w: u32,
    h: u32,
    boxes: &[[f32; 4]],
) -> Vec<([u8; 3], [u8; 3])> {
    let wf = w as f32;
    let hf = h as f32;
    boxes
        .iter()
        .map(|b| {
            let px = [b[0] * wf, b[1] * hf, b[2] * wf, b[3] * hf];
            let bh = (px[3] - px[1]).max(1.0);
            let bg = ring_bg(rgb, w, h, px, (bh * 0.35).max(1.0));
            let fg = match ink_in_box(rgb, w, h, px, bg) {
                Some(info) => info.fg,
                None => {
                    let lum =
                        (bg[0] as u32 * 299 + bg[1] as u32 * 587 + bg[2] as u32 * 114) / 1000;
                    if lum > 140 { [24, 24, 24] } else { [245, 245, 245] }
                }
            };
            (bg, fg)
        })
        .collect()
}

/// 把已知文本框（PDF 文本层的 glyph bounds）吸附到页面真实墨迹上。
///
/// PDF 里的 bounds 来自字体度量，遇到子集字体/合成字形时会和实际画面差好几像素，
/// 直接按 bounds 铺白块会在字头留下一道残影。这里按 em 外扩一圈重新取墨迹包围盒，
/// 只在「新框与旧框重叠足够多、高度没有翻倍」时采纳，避免把相邻行或图片吸进来。
pub fn snap_boxes_to_ink(rgb: &[u8], w: u32, h: u32, boxes: &mut [[f32; 4]], ems: &[f32]) {
    let wf = w as f32;
    let hf = h as f32;
    if wf <= 1.0 || hf <= 1.0 {
        return;
    }
    for (i, b) in boxes.iter_mut().enumerate() {
        let em = ems.get(i).copied().unwrap_or(0.0);
        if em <= 0.0 || b[2] <= b[0] || b[3] <= b[1] {
            continue;
        }
        let em_px = (em * hf).max(4.0);
        let pad_v = (em_px * 0.40).min(hf * 0.04);
        let pad_h = (em_px * 0.22).min(wf * 0.02);
        let win = [
            (b[0] * wf - pad_h).clamp(0.0, wf - 1.0),
            (b[1] * hf - pad_v).clamp(0.0, hf - 1.0),
            (b[2] * wf + pad_h).clamp(0.0, wf - 1.0),
            (b[3] * hf + pad_v).clamp(0.0, hf - 1.0),
        ];
        if win[2] - win[0] < 4.0 || win[3] - win[1] < 4.0 {
            continue;
        }
        let bg = ring_bg(rgb, w, h, win, (em_px * 0.35).max(1.5));
        let Some(info) = ink_in_box_ex(rgb, w, h, win, bg, true) else {
            continue;
        };
        // 敏感模式下相邻行的笔画/下伸部也可能被吸进来，限制在原框附近的合理范围
        let max_up = em_px * 0.35;
        let max_dn = em_px * 0.15;
        let max_side = em_px * 0.25;
        let top = info.y0.max(b[1] * hf - max_up);
        let bottom = (info.y1 + 1.0).min(b[3] * hf + max_dn);
        let left = info.x0.max(b[0] * wf - max_side);
        let right = (info.x1 + 1.0).min(b[2] * wf + max_side);
        // 单像素边界转成「覆盖到像素外沿」的归一化矩形。
        // 用并集而不是替换：文本层框和实际墨迹各有偏差，取并集才能两边都盖住，
        // 只取墨迹会因为细尖像素太淡而缩框，反而露出原来的笔画。
        let nb = [
            (left / wf).min(b[0]),
            (top / hf).min(b[1]),
            (right.min(wf) / wf).max(b[2]),
            (bottom.min(hf) / hf).max(b[3]),
        ];
        let new_h = nb[3] - nb[1];
        let old_h = b[3] - b[1];
        // 并集只会变大：高度涨到 1.6 倍以上说明吸进了相邻行，放弃这次吸附
        if new_h < old_h * 1.6 {
            *b = nb;
        }
    }
}

/// 文本框左侧常常贴着「引线点」「项目符号」这类孤立的 1–2px 小墨点：
/// 它们不在文本层的 bounds 里，覆盖时会被留在原地，看起来像数字前面多了一个撇。
/// 这里向左扫一小段，只吞掉体量很小的孤立墨块，碰到成片的邻字就立即放弃。
pub fn absorb_left_ticks(rgb: &[u8], w: u32, h: u32, boxes: &mut [[f32; 4]], ems: &[f32]) {
    let wf = w as f32;
    let hf = h as f32;
    if wf <= 2.0 || hf <= 2.0 {
        return;
    }
    for (i, b) in boxes.iter_mut().enumerate() {
        let em = ems.get(i).copied().unwrap_or(0.0);
        if em <= 0.0 || b[2] <= b[0] {
            continue;
        }
        let em_px = (em * hf).max(4.0);
        let strip = (em_px * 0.30).clamp(1.0, 48.0);
        let x0 = (b[0] * wf).round() as i32;
        let y0 = (b[1] * hf).floor().max(0.0) as i32;
        let y1 = (b[3] * hf).ceil().min(hf - 1.0) as i32;
        if y1 <= y0 || x0 < 2 {
            continue;
        }
        let bh = (y1 - y0 + 1) as f32;
        // 背景取框内中位数亮度，墨点判断只跟它比
        let mut lums: Vec<u8> = Vec::new();
        for y in y0..=y1 {
            for x in (x0 - 1).max(0)..(b[2] * wf).min(wf - 1.0) as i32 {
                let idx = (y as usize * w as usize + x as usize) * 3;
                let r = rgb[idx] as u32;
                let g = rgb[idx + 1] as u32;
                let bl = rgb[idx + 2] as u32;
                lums.push(((r * 299 + g * 587 + bl * 114) / 1000) as u8);
            }
        }
        if lums.is_empty() {
            continue;
        }
        let bg = median_u8(&mut lums) as i32;
        let thr = bg - 40;
        let mut dark_cols = 0usize;
        let mut dark_px = 0usize;
        let mut hit: Option<i32> = None;
        let mut x = x0 - 1;
        while x as f32 >= (b[0] * wf) - strip && x >= 0 {
            let mut col_dark = 0usize;
            for y in y0..=y1 {
                let idx = (y as usize * w as usize + x as usize) * 3;
                let r = rgb[idx] as u32;
                let g = rgb[idx + 1] as u32;
                let bl = rgb[idx + 2] as u32;
                let lum = ((r * 299 + g * 587 + bl * 114) / 1000) as i32;
                if lum < thr {
                    col_dark += 1;
                }
            }
            if col_dark > 0 {
                // 单列墨量太高说明是邻字的笔画，不是孤立小点
                if col_dark as f32 > bh * 0.55 {
                    hit = None;
                    break;
                }
                dark_cols += 1;
                dark_px += col_dark;
                hit = Some(x);
            }
            x -= 1;
        }
        let Some(left) = hit else { continue };
        // 墨块整体体量必须很小（点、短线），否则宁可不动
        if dark_px as f32 > bh * 0.55 || dark_cols > (strip * 0.5) as usize {
            continue;
        }
        let new_x0 = ((left - 1) as f32 / wf).max(0.0);
        if new_x0 < b[0] {
            b[0] = new_x0;
        }
    }
}

/// 对紧排 RGB8 像素执行 OCR（模型插件未安装时返回错误）
pub fn recognize_rgb(
    rgb: &[u8],
    width: u32,
    height: u32,
    model_id: &str,
) -> Result<OcrResult, String> {
    recognize_rgb_tuned(rgb, width, height, model_id, OcrTuning::default())
}

/// 可调参版本的 OCR
pub fn recognize_rgb_tuned(
    rgb: &[u8],
    width: u32,
    height: u32,
    model_id: &str,
    tuning: OcrTuning,
) -> Result<OcrResult, String> {
    let pack = find_model(model_id).ok_or_else(|| "未知的 OCR 模型".to_string())?;
    let (det, rec, dict) = model_paths(model_id)
        .ok_or_else(|| "OCR 模型尚未安装，请先在设置中心下载模型".to_string())?;
    if width == 0 || height == 0 || rgb.len() < width as usize * height as usize * 3 {
        return Err("图像尺寸无效".to_string());
    }
    let started = std::time::Instant::now();
    let max_side = tuning.max_side_len.max(640.0);
    let mut cfg = rusto::InitializeConfig::ppv6(det, rec, dict);
    cfg.det.limit_side_len = tuning.det_limit_side_len.max(320);
    cfg.det.unclip_ratio = tuning.det_unclip_ratio.clamp(1.0, 2.4);
    cfg.global.max_side_len = max_side;
    let mut engine = rusto::RustO::initialize(cfg).map_err(|e| format!("OCR 引擎初始化失败：{e}"))?;
    let mut opts = rusto::OcrRunOptions::default();
    opts.output = rusto::OutputGranularity::Lines;
    opts.text_score = Some(tuning.text_score.clamp(0.05, 0.95));
    opts.max_side_len = Some(max_side);
    let stride = width as usize * 3;
    let res = engine
        .detect_text_rgb(rgb, width, height, stride, &opts)
        .map_err(|e| format!("OCR 识别失败：{e}"))?;
    let wf = width as f32;
    let hf = height as f32;
    let lines = match res {
        rusto::DetectTextResult::Structured(items) => {
            build_pixel_lines(rgb, width, height, items)
                .into_iter()
                .map(|l| OcrLine {
                    text: l.text,
                    score: l.score,
                    x0: (l.b[0] / wf).clamp(0.0, 1.0),
                    y0: (l.b[1] / hf).clamp(0.0, 1.0),
                    x1: (l.b[2] / wf).clamp(0.0, 1.0),
                    y1: (l.b[3] / hf).clamp(0.0, 1.0),
                    em: l.em,
                    bg: l.bg,
                    fg: l.fg,
                })
                .collect::<Vec<_>>()
        }
        rusto::DetectTextResult::Spatial(text) => text
            .lines()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|text| OcrLine {
                text,
                score: 0.0,
                x0: 0.0,
                y0: 0.0,
                x1: 0.0,
                y1: 0.0,
                em: 0.0,
                bg: [255, 255, 255],
                fg: [20, 20, 20],
            })
            .collect(),
    };
    let text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(OcrResult {
        lines,
        text,
        elapsed_ms: started.elapsed().as_millis(),
        model_name: pack.name.to_string(),
    })
}

/// 对 RGBA 图片执行 OCR（自动把透明像素合成到白底）
pub fn recognize_rgba(
    img: &image::RgbaImage,
    model_id: &str,
) -> Result<OcrResult, String> {
    let (w, h) = img.dimensions();
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for p in img.pixels() {
        let a = p[3] as u32;
        if a == 255 {
            rgb.extend_from_slice(&[p[0], p[1], p[2]]);
        } else {
            let inv = 255 - a;
            rgb.push(((p[0] as u32 * a + 255 * inv) / 255) as u8);
            rgb.push(((p[1] as u32 * a + 255 * inv) / 255) as u8);
            rgb.push(((p[2] as u32 * a + 255 * inv) / 255) as u8);
        }
    }
    recognize_rgb(&rgb, w, h, model_id)
}