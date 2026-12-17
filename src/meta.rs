//! 格式参数探测：直接读文件头，按容器给出「色彩空间 / ICC / 扫描方式 / 压缩 / EXIF」。
//!
//! 原则：读不出来就不显示那一行，绝不靠扩展名瞎猜容器语义。
//! 所有函数都接受完整文件字节，越界一律返回 None。

pub type Row = (&'static str, String);

/// 卡片里额外行最多显示几条，再多会把高度撑开
const MAX_EXTRA: usize = 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Png,
    Jpeg,
    Webp,
    Gif,
    Bmp,
    Tiff,
    Tga,
    Qoi,
    Hdr,
    Exr,
    Ico,
    Other,
}

fn sniff(raw: &[u8], ext: &str) -> Kind {
    if raw.len() >= 8 && raw[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Kind::Png;
    }
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xD8 {
        return Kind::Jpeg;
    }
    if raw.len() >= 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        return Kind::Webp;
    }
    if raw.len() >= 6 && (&raw[..6] == b"GIF87a" || &raw[..6] == b"GIF89a") {
        return Kind::Gif;
    }
    if raw.len() >= 2 && &raw[..2] == b"BM" {
        return Kind::Bmp;
    }
    if raw.len() >= 4 && (&raw[..4] == b"II*\0" || &raw[..4] == b"MM\0*") {
        return Kind::Tiff;
    }
    if raw.len() >= 4 && &raw[..4] == b"qoif" {
        return Kind::Qoi;
    }
    if raw.len() >= 4 && raw[..4] == [0x76, 0x2F, 0x31, 0x01] {
        return Kind::Exr;
    }
    if raw.len() >= 10 && raw.starts_with(b"#?RADIANCE") {
        return Kind::Hdr;
    }
    if raw.len() >= 4 && raw[..4] == [0x00, 0x00, 0x01, 0x00] {
        return Kind::Ico;
    }
    match ext {
        "tga" => Kind::Tga,
        "hdr" => Kind::Hdr,
        _ => Kind::Other,
    }
}

fn add(rows: &mut Vec<Row>, k: &'static str, v: impl Into<String>) {
    let v = v.into();
    if !v.is_empty() {
        rows.push((k, v));
    }
}

/// 「色彩空间」这一行的取值：能解析出 profile 就写它的名字，并在真的转了 sRGB 时标注
fn cs_value(raw: &[u8], ext: &str, has_icc_bytes: bool, fallback: &str) -> String {
    match crate::viewer::icc_profile(raw, ext) {
        Some(p) => {
            if p.needs_transform() {
                format!("{} · 已转 sRGB", p.name)
            } else {
                format!("{} · ICC 有", p.name)
            }
        }
        None if has_icc_bytes => "ICC 有（无法解析）".to_string(),
        None => format!("{fallback} · ICC 无"),
    }
}

/// 入口：返回要追加到图片信息卡的行。
pub fn extra_rows(raw: &[u8], ext: &str) -> Vec<Row> {
    let kind = sniff(raw, ext);
    let mut rows: Vec<Row> = Vec::new();
    let mut exif: Option<Vec<u8>> = None;

    match kind {
        Kind::Png => png(raw, &mut rows, &mut exif),
        Kind::Jpeg => jpeg(raw, &mut rows, &mut exif),
        Kind::Webp => webp(raw, &mut rows, &mut exif),
        Kind::Gif => gif(raw, &mut rows),
        Kind::Bmp => bmp(raw, &mut rows),
        Kind::Tiff => tiff(raw, &mut rows, &mut exif),
        Kind::Tga => tga(raw, &mut rows),
        Kind::Qoi => qoi(raw, &mut rows),
        Kind::Hdr => {
            add(&mut rows, "色彩空间", "线性 RGBE");
            add(&mut rows, "压缩", "RLE（Radiance）");
        }
        Kind::Exr => exr(raw, &mut rows),
        Kind::Ico => add(&mut rows, "压缩", "内嵌 PNG / BMP"),
        Kind::Other => {}
    }

    if let Some(t) = exif {
        exif_rows(&t, &mut rows);
    }
    rows.truncate(MAX_EXTRA);
    rows
}

// ---------- PNG ----------

fn png(raw: &[u8], rows: &mut Vec<Row>, exif: &mut Option<Vec<u8>>) {
    if raw.len() < 33 {
        return;
    }
    let interlace = raw[28];
    let mut i = 8usize;
    let mut srgb = false;
    let mut icc: Option<String> = None;
    let mut gamma: Option<u32> = None;
    while i + 12 <= raw.len() {
        let len = u32::from_be_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]) as usize;
        let kind = &raw[i + 4..i + 8];
        let data = if i + 8 + len <= raw.len() {
            &raw[i + 8..i + 8 + len]
        } else {
            &[][..]
        };
        match kind {
            b"sRGB" => srgb = true,
            b"iCCP" => {
                let name = data.split(|c| *c == 0).next().unwrap_or(&[]);
                icc = Some(String::from_utf8_lossy(name).trim().to_string());
            }
            b"gAMA" if data.len() >= 4 => {
                gamma = Some(u32::from_be_bytes([data[0], data[1], data[2], data[3]]));
            }
            b"eXIf" => *exif = Some(data.to_vec()),
            b"IEND" => break,
            _ => {}
        }
        i += 12 + len;
    }

    let cs = if srgb {
        "sRGB".to_string()
    } else if let Some(g) = gamma {
        if g > 0 {
            format!("Gamma {:.2}", 100_000.0 / f64::from(g))
        } else {
            "未标注".to_string()
        }
    } else {
        "未标注".to_string()
    };
    add(rows, "色彩空间", cs_value(raw, "png", icc.is_some(), &cs));
    add(
        rows,
        "扫描",
        if interlace == 1 { "Adam7 隔行" } else { "逐行" },
    );
    add(rows, "压缩", "无损 · Deflate");
}

// ---------- JPEG ----------

fn jpeg(raw: &[u8], rows: &mut Vec<Row>, exif: &mut Option<Vec<u8>>) {
    let mut i = 2usize;
    let mut icc = false;
    let mut sof: Option<u8> = None;
    while i + 4 <= raw.len() {
        if raw[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = raw[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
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
        if marker == 0xE2 && seg.starts_with(b"ICC_PROFILE\0") {
            icc = true;
        }
        if marker == 0xE1 && seg.len() > 6 && seg.starts_with(b"Exif\0\0") {
            *exif = Some(seg[6..].to_vec());
        }
        if (0xC0..=0xCF).contains(&marker) && marker != 0xC4 && marker != 0xC8 && marker != 0xCC {
            sof = Some(marker);
        }
        i += 2 + len;
    }

    let progressive = matches!(sof, Some(0xC2) | Some(0xC6) | Some(0xCA));
    let lossless = matches!(sof, Some(0xC3) | Some(0xC7) | Some(0xCB) | Some(0xCD..=0xCF));
    add(rows, "压缩", match (lossless, progressive) {
            (true, _) => "无损 · JPEG-LS",
            (false, true) => "有损 · 渐进式",
            _ => "有损 · 基线",
        });
    add(
        rows,
        "色彩空间",
        cs_value(raw, "jpeg", icc, "sRGB（推定）"),
    );
}

// ---------- WebP ----------

fn webp(raw: &[u8], rows: &mut Vec<Row>, exif: &mut Option<Vec<u8>>) {
    if raw.len() < 16 {
        return;
    }
    let mut i = 12usize;
    let mut icc = false;
    let mut vp8x = false;
    let mut codec = "";
    while i + 8 <= raw.len() {
        let fourcc = &raw[i..i + 4];
        let size = u32::from_le_bytes([raw[i + 4], raw[i + 5], raw[i + 6], raw[i + 7]]) as usize;
        let data_end = (i + 8 + size).min(raw.len());
        let data = &raw[i + 8..data_end];
        match fourcc {
            b"VP8 " => codec = "有损 · VP8",
            b"VP8L" => codec = "无损 · VP8L",
            b"VP8X" => vp8x = true,
            b"ICCP" => icc = true,
            b"EXIF" => {
                let t = if data.starts_with(b"Exif\0\0") {
                    &data[6..]
                } else {
                    data
                };
                *exif = Some(t.to_vec());
            }
            _ => {}
        }
        i += 8 + size + (size & 1);
    }
    add(rows, "压缩", codec);
    add(rows, "色彩空间", cs_value(raw, "webp", icc, "sRGB"));
    let _ = vp8x;
}

// ---------- GIF ----------

fn gif(raw: &[u8], rows: &mut Vec<Row>) {
    if raw.len() < 13 {
        return;
    }
    let packed = raw[10];
    let gct = packed & 0x80 != 0;
    let bits = (packed & 0x07) + 1;
    // 找第一个图像描述符（0x2C），它的 packed 位 6 是隔行标记
    let mut i = 13usize;
    if gct {
        i += 3 * (1usize << bits);
    }
    let mut interlace = None;
    let mut lct_bits: Option<u8> = None;
    while i + 10 <= raw.len() {
        match raw[i] {
            0x2C => {
                let p = raw[i + 9];
                interlace = Some(p & 0x40 != 0);
                if p & 0x80 != 0 {
                    lct_bits = Some((p & 0x07) + 1);
                }
                break;
            }
            0x21 => {
                if i + 2 > raw.len() {
                    break;
                }
                i += 2;
                while i < raw.len() {
                    let n = raw[i] as usize;
                    i += 1;
                    if n == 0 {
                        break;
                    }
                    i += n;
                }
            }
            _ => break,
        }
    }
    add(rows, "色彩空间", "调色板索引");
    // 局部色表优先（很多编码器只给每帧写局部表，全局表是占位的 2 色）
    if let Some(b) = lct_bits.or(if gct { Some(bits) } else { None }) {
        add(
            rows,
            "调色板",
            format!("{b} 位 · {} 色", 1usize << b),
        );
    }
    if let Some(il) = interlace {
        add(rows, "扫描", if il { "隔行" } else { "逐行" });
    }
    add(rows, "压缩", "无损 · LZW");
}

// ---------- BMP ----------

fn bmp(raw: &[u8], rows: &mut Vec<Row>) {
    if raw.len() < 34 {
        return;
    }
    let hdr = u32::from_le_bytes([raw[14], raw[15], raw[16], raw[17]]);
    if hdr < 40 {
        add(rows, "压缩", "无压缩");
        return;
    }
    let comp = u32::from_le_bytes([raw[30], raw[31], raw[32], raw[33]]);
    let text = match comp {
        0 => "无压缩",
        1 => "RLE8",
        2 => "RLE4",
        3 => "位域（BITFIELDS）",
        4 => "JPEG 内嵌",
        5 => "PNG 内嵌",
        _ => "未知",
    };
    add(rows, "压缩", text);
    add(rows, "色彩空间", "sRGB（推定）");
}

// ---------- TIFF ----------

fn tiff(raw: &[u8], rows: &mut Vec<Row>, exif: &mut Option<Vec<u8>>) {
    let t = match Tiff::new(raw) {
        Some(t) => t,
        None => return,
    };
    let ifd0 = match t.ifd(t.first_ifd()) {
        Some(v) => v,
        None => return,
    };
    let mut comp: Option<u32> = None;
    let mut photo: Option<u32> = None;
    let mut icc = false;
    for e in &ifd0 {
        match e.tag {
            0x0103 => comp = t.uint(e),
            0x0106 => photo = t.uint(e),
            0x8773 => icc = true,
            _ => {}
        }
    }
    let photo_label = match photo {
        Some(5) => "CMYK",
        Some(6) => "YCbCr",
        Some(3) => "调色板索引",
        Some(1) => "灰度",
        _ => "",
    };
    add(
        rows,
        "色彩空间",
        if photo_label.is_empty() || photo_label == "灰度" {
            cs_value(raw, "tiff", icc, "sRGB（推定）")
        } else {
            // CMYK / YCbCr 暂不转换，如实标出来
            format!(
                "{photo_label} · ICC {}",
                if icc { "有（未转换）" } else { "无" }
            )
        },
    );
    add(
        rows,
        "压缩",
        match comp {
            Some(1) | None => "无压缩",
            Some(5) => "无损 · LZW",
            Some(7) => "有损 · JPEG",
            Some(8) | Some(32946) => "无损 · Deflate",
            Some(32773) => "无损 · PackBits",
            Some(2) => "CCITT RLE",
            _ => "未知",
        },
    );
    // TIFF 本身就是 TIFF 容器，直接把整段交给 EXIF 解析
    *exif = Some(raw.to_vec());
}

// ---------- TGA ----------

fn tga(raw: &[u8], rows: &mut Vec<Row>) {
    if raw.len() < 18 {
        return;
    }
    let ty = raw[2];
    let rle = matches!(ty, 9 | 10 | 11);
    add(rows, "压缩", if rle { "RLE" } else { "无压缩" });
    add(
        rows,
        "色彩空间",
        match ty {
            1 | 9 => "调色板索引",
            3 | 11 => "灰度",
            _ => "BGR（未标注）",
        },
    );
}

// ---------- QOI ----------

fn qoi(raw: &[u8], rows: &mut Vec<Row>) {
    if raw.len() < 14 {
        return;
    }
    add(
        rows,
        "色彩空间",
        if raw[13] == 0 {
            "sRGB"
        } else {
            "线性（Linear）"
        },
    );
    add(rows, "压缩", "无损 · QOI");
}

// ---------- OpenEXR ----------

fn exr(raw: &[u8], rows: &mut Vec<Row>) {
    add(rows, "色彩空间", "线性（浮点）");
    // 头部是一串 null 分隔的 name/type/size/value，直到空 name
    let mut i = 8usize;
    let mut comp = None;
    while i < raw.len() && raw[i] != 0 {
        let name_end = match raw[i..].iter().position(|c| *c == 0) {
            Some(p) => i + p,
            None => break,
        };
        let name = String::from_utf8_lossy(&raw[i..name_end]).to_string();
        let mut p = name_end + 1;
        let type_end = match raw[p..].iter().position(|c| *c == 0) {
            Some(x) => p + x,
            None => break,
        };
        p = type_end + 1;
        if p + 4 > raw.len() {
            break;
        }
        let size = u32::from_le_bytes([raw[p], raw[p + 1], raw[p + 2], raw[p + 3]]) as usize;
        p += 4;
        if p + size > raw.len() {
            break;
        }
        if name == "compression" && size >= 1 {
            comp = Some(raw[p]);
        }
        i = p + size;
    }
    add(
        rows,
        "压缩",
        match comp {
            Some(0) => "无压缩",
            Some(1) => "RLE",
            Some(2) => "ZIPS",
            Some(3) => "ZIP",
            Some(4) => "PIZ",
            Some(5) => "PXR24",
            Some(6) => "B44",
            Some(7) => "B44A",
            Some(8) => "DWAA",
            Some(9) => "DWAB",
            _ => "",
        },
    );
}

// ---------- EXIF ----------

struct Entry {
    tag: u16,
    ty: u16,
    count: u32,
    at: usize,
}

struct Tiff<'a> {
    b: &'a [u8],
    le: bool,
}

fn type_size(ty: u16) -> usize {
    match ty {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => 1,
    }
}

impl<'a> Tiff<'a> {
    fn new(b: &'a [u8]) -> Option<Self> {
        if b.len() < 8 {
            return None;
        }
        let le = &b[..2] == b"II";
        if !le && &b[..2] != b"MM" {
            return None;
        }
        Some(Self { b, le })
    }

    fn u16(&self, o: usize) -> Option<u16> {
        if o + 2 > self.b.len() {
            return None;
        }
        Some(if self.le {
            u16::from_le_bytes([self.b[o], self.b[o + 1]])
        } else {
            u16::from_be_bytes([self.b[o], self.b[o + 1]])
        })
    }

    fn u32(&self, o: usize) -> Option<u32> {
        if o + 4 > self.b.len() {
            return None;
        }
        Some(if self.le {
            u32::from_le_bytes([self.b[o], self.b[o + 1], self.b[o + 2], self.b[o + 3]])
        } else {
            u32::from_be_bytes([self.b[o], self.b[o + 1], self.b[o + 2], self.b[o + 3]])
        })
    }

    fn first_ifd(&self) -> usize {
        self.u32(4).unwrap_or(0) as usize
    }

    fn ifd(&self, off: usize) -> Option<Vec<Entry>> {
        let n = self.u16(off)? as usize;
        let mut v = Vec::with_capacity(n.min(96));
        for k in 0..n.min(256) {
            let e = off + 2 + k * 12;
            if e + 12 > self.b.len() {
                break;
            }
            let (tag, ty, count) = (self.u16(e)?, self.u16(e + 2)?, self.u32(e + 4)?);
            let size = type_size(ty).saturating_mul(count as usize);
            let at = if size <= 4 {
                e + 8
            } else {
                self.u32(e + 8)? as usize
            };
            if size > 0 && at + size > self.b.len() {
                continue;
            }
            v.push(Entry {
                tag,
                ty,
                count,
                at,
            });
        }
        Some(v)
    }

    fn bytes(&self, e: &Entry) -> &'a [u8] {
        let n = type_size(e.ty).saturating_mul(e.count as usize);
        let end = (e.at + n).min(self.b.len());
        if e.at >= end {
            &[]
        } else {
            &self.b[e.at..end]
        }
    }

    fn ascii(&self, e: &Entry) -> String {
        let b = self.bytes(e);
        let s = String::from_utf8_lossy(b);
        s.trim_matches(|c: char| c == '\0' || c.is_whitespace())
            .to_string()
    }

    fn uint(&self, e: &Entry) -> Option<u32> {
        match e.ty {
            3 => self.u16(e.at).map(u32::from),
            4 => self.u32(e.at),
            1 => self.bytes(e).first().map(|v| u32::from(*v)),
            _ => None,
        }
    }

    fn rational(&self, e: &Entry) -> Option<f64> {
        if e.ty != 5 && e.ty != 10 {
            return None;
        }
        let num = self.u32(e.at)?;
        let den = self.u32(e.at + 4)?;
        if den == 0 {
            return None;
        }
        Some(f64::from(num) / f64::from(den))
    }
}

fn fmt_exposure(v: f64) -> String {
    if v <= 0.0 {
        return String::new();
    }
    if v >= 1.0 {
        format!("{v:.1} s")
    } else {
        format!("1/{} s", (1.0 / v).round() as u32)
    }
}

fn fmt_mm(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{:.0} mm", v)
    } else {
        format!("{v:.1} mm")
    }
}

fn exif_rows(tiff: &[u8], rows: &mut Vec<Row>) {
    let t = match Tiff::new(tiff) {
        Some(t) => t,
        None => return,
    };
    let ifd0 = match t.ifd(t.first_ifd()) {
        Some(v) => v,
        None => return,
    };
    let (mut make, mut model) = (String::new(), String::new());
    let mut sub: Option<usize> = None;
    for e in &ifd0 {
        match e.tag {
            0x010F => make = t.ascii(e),
            0x0110 => model = t.ascii(e),
            0x8769 => sub = t.uint(e).map(|v| v as usize),
            _ => {}
        }
    }
    let subs = sub.and_then(|o| t.ifd(o)).unwrap_or_default();
    let (mut lens, mut expo, mut fnum, mut iso, mut focal, mut when) =
        (String::new(), String::new(), String::new(), String::new(), String::new(), String::new());
    for e in &subs {
        match e.tag {
            0xA434 => lens = t.ascii(e),
            0x829A => {
                if let Some(v) = t.rational(e) {
                    expo = fmt_exposure(v);
                }
            }
            0x829D => {
                if let Some(v) = t.rational(e) {
                    fnum = format!("f/{v:.1}");
                }
            }
            0x8827 => {
                if let Some(v) = t.uint(e) {
                    iso = format!("ISO {v}");
                }
            }
            0x920A => {
                if let Some(v) = t.rational(e) {
                    focal = fmt_mm(v);
                }
            }
            0x9003 => when = t.ascii(e),
            _ => {}
        }
    }

    // 相机：Make 和 Model 常常重复（"Apple" + "Apple iPhone 14 Pro"）
    let mut cam = model.clone();
    if cam.is_empty() {
        cam = make.clone();
    } else if !make.is_empty() && !cam.to_lowercase().starts_with(&make.to_lowercase()) {
        cam = format!("{make} {model}");
    }
    add(rows, "相机", cam.trim().to_string());

    let mut shot: Vec<String> = Vec::new();
    if !expo.is_empty() {
        shot.push(expo);
    }
    if !fnum.is_empty() {
        shot.push(fnum);
    }
    if !iso.is_empty() {
        shot.push(iso);
    }
    add(rows, "曝光", shot.join(" · "));
    add(rows, "镜头", lens);
    add(rows, "焦距", focal);
    // 2025:03:02 14:21:07 → 2025-03-02 14:21
    if when.len() >= 16 {
        let mut s = when.clone();
        s = s.replacen(':', "-", 1);
        s = s.replacen(':', "-", 1);
        s.truncate(16);
        add(rows, "时间", s);
    }
}