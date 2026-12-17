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
    /// 文字框在 OCR 渲染图（旋转后）中的归一化坐标（已略微外扩，用于覆盖原文字）
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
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
    // 纯白页面的背景采样偶尔会带一点点灰，归一到纯白更干净
    if bg[0] >= 246 && bg[1] >= 246 && bg[2] >= 246 {
        bg = [255, 255, 255];
    }
    (bg, fg)
}

/// 对紧排 RGB8 像素执行 OCR（模型插件未安装时返回错误）
pub fn recognize_rgb(
    rgb: &[u8],
    width: u32,
    height: u32,
    model_id: &str,
) -> Result<OcrResult, String> {
    let pack = find_model(model_id).ok_or_else(|| "未知的 OCR 模型".to_string())?;
    let (det, rec, dict) = model_paths(model_id)
        .ok_or_else(|| "OCR 模型尚未安装，请先在设置中心下载模型".to_string())?;
    if width == 0 || height == 0 || rgb.len() < width as usize * height as usize * 3 {
        return Err("图像尺寸无效".to_string());
    }
    let started = std::time::Instant::now();
    let cfg = rusto::InitializeConfig::ppv6(det, rec, dict);
    let mut engine = rusto::RustO::initialize(cfg).map_err(|e| format!("OCR 引擎初始化失败：{e}"))?;
    let mut opts = rusto::OcrRunOptions::default();
    opts.output = rusto::OutputGranularity::Lines;
    opts.text_score = Some(0.35);
    let stride = width as usize * 3;
    let res = engine
        .detect_text_rgb(rgb, width, height, stride, &opts)
        .map_err(|e| format!("OCR 识别失败：{e}"))?;
    let wf = width as f32;
    let hf = height as f32;
    let lines = match res {
        rusto::DetectTextResult::Structured(items) => items
            .into_iter()
            .filter_map(|it| {
                let text = it.text.trim().to_string();
                if text.is_empty() {
                    return None;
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
                if !minx.is_finite() || !miny.is_finite() {
                    minx = 0.0;
                    miny = 0.0;
                    maxx = 0.0;
                    maxy = 0.0;
                }
                let (nx0, ny0, nx1, ny1, bg, fg) = if maxx > minx && maxy > miny {
                    let bh = (maxy - miny).max(1.0);
                    let pad_x = (bh * 0.12).max(2.0);
                    let pad_y = (bh * 0.18).max(1.5);
                    let ex0 = (minx - pad_x).clamp(0.0, wf);
                    let ey0 = (miny - pad_y).clamp(0.0, hf);
                    let ex1 = (maxx + pad_x).clamp(0.0, wf);
                    let ey1 = (maxy + pad_y).clamp(0.0, hf);
                    let (bg, fg) =
                        sample_box_colors(rgb, width, height, ex0, ey0, ex1, ey1, minx, miny, maxx, maxy);
                    (ex0 / wf, ey0 / hf, ex1 / wf, ey1 / hf, bg, fg)
                } else {
                    (0.0, 0.0, 0.0, 0.0, [255, 255, 255], [20, 20, 20])
                };
                Some(OcrLine {
                    text,
                    score: it.score,
                    x0: nx0,
                    y0: ny0,
                    x1: nx1,
                    y1: ny1,
                    bg,
                    fg,
                })
            })
            .collect::<Vec<_>>(),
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