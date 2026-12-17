//! 大型 TIFF 的快速探测与按区域流式解码。
//!
//! 显微摄影 / 扫描类 TIFF 常见「无压缩 + 每行一个 strip」的布局，单张文件可达
//! 数百 MB 甚至数 GB。这里只读文件头与 IFD，行列数据按需随机读取，不会把整张
//! 图展开成 RGBA 常驻内存，也不受 image crate 512 MB 默认分配上限影响。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Endian {
    Little,
    Big,
}

fn u16_at(b: &[u8], e: Endian) -> u16 {
    let a = [b[0], b[1]];
    match e {
        Endian::Little => u16::from_le_bytes(a),
        Endian::Big => u16::from_be_bytes(a),
    }
}

fn u32_at(b: &[u8], e: Endian) -> u32 {
    let a = [b[0], b[1], b[2], b[3]];
    match e {
        Endian::Little => u32::from_le_bytes(a),
        Endian::Big => u32::from_be_bytes(a),
    }
}

fn u64_at(b: &[u8], e: Endian) -> u64 {
    let a = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
    match e {
        Endian::Little => u64::from_le_bytes(a),
        Endian::Big => u64::from_be_bytes(a),
    }
}

/// 解析得到的 TIFF IFD 元数据
#[derive(Clone)]
pub struct TiffInfo {
    pub endian: Endian,
    pub bigtiff: bool,
    pub file_len: u64,
    pub width: u32,
    pub height: u32,
    pub bits_per_sample: Vec<u16>,
    pub compression: u16,
    pub photometric: u16,
    pub samples_per_pixel: u16,
    pub planar_config: u16,
    pub predictor: u16,
    pub orientation: u16,
    pub sample_format: Vec<u16>,
    pub extra_samples: Vec<u16>,
    pub dpi: Option<(u32, u32)>,
    pub rows_per_strip: u32,
    pub strip_offsets: Vec<u64>,
    pub strip_byte_counts: Vec<u64>,
    pub tile_width: u32,
    pub tile_height: u32,
    pub tile_offsets: Vec<u64>,
    pub tile_byte_counts: Vec<u64>,
    pub colormap: Option<Vec<u16>>,
    pub icc_profile: Option<Vec<u8>>,
}

struct RawEntry {
    tag: u16,
    typ: u16,
    count: u64,
    field: [u8; 8],
}

struct TiffReader {
    file: File,
    endian: Endian,
    bigtiff: bool,
    file_len: u64,
}

fn type_size(typ: u16) -> Option<usize> {
    Some(match typ {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 | 16 | 17 | 18 => 8,
        _ => return None,
    })
}

impl TiffReader {
    fn new(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("读取失败：{e}"))?;
        let file_len = file
            .metadata()
            .map_err(|e| format!("读取失败：{e}"))?
            .len();
        if file_len < 8 {
            return Err("TIFF 文件头不完整".to_string());
        }
        let mut head = [0u8; 8];
        file.read_exact(&mut head)
            .map_err(|e| format!("TIFF 文件头读取失败：{e}"))?;
        let endian = match &head[0..2] {
            b"II" => Endian::Little,
            b"MM" => Endian::Big,
            _ => return Err("不是有效的 TIFF 文件".to_string()),
        };
        let magic = u16_at(&head[2..4], endian);
        let bigtiff = match magic {
            42 => false,
            43 => true,
            _ => return Err(format!("不支持的 TIFF 魔数：{magic}")),
        };
        Ok(Self {
            file,
            endian,
            bigtiff,
            file_len,
        })
    }

    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<(), String> {
        let end = off
            .checked_add(buf.len() as u64)
            .ok_or_else(|| "TIFF 偏移溢出".to_string())?;
        if end > self.file_len {
            return Err("TIFF 数据超出文件范围".to_string());
        }
        self.file
            .seek(SeekFrom::Start(off))
            .map_err(|e| format!("TIFF 定位失败：{e}"))?;
        self.file
            .read_exact(buf)
            .map_err(|e| format!("TIFF 读取失败：{e}"))
    }

    fn read_vec(&mut self, off: u64, len: usize) -> Result<Vec<u8>, String> {
        if len > 256 * 1024 * 1024 {
            return Err("TIFF 数据块过大".to_string());
        }
        let mut buf = vec![0u8; len];
        self.read_at(off, &mut buf)?;
        Ok(buf)
    }

    fn first_ifd_offset(&mut self) -> Result<u64, String> {
        if !self.bigtiff {
            let mut b = [0u8; 4];
            self.read_at(4, &mut b)?;
            Ok(u64::from(u32_at(&b, self.endian)))
        } else {
            if self.file_len < 16 {
                return Err("BigTIFF 文件头不完整".to_string());
            }
            let mut b = [0u8; 8];
            self.read_at(8, &mut b)?;
            Ok(u64_at(&b, self.endian))
        }
    }
}

fn read_ifd_entries(r: &mut TiffReader, offset: u64) -> Result<(Vec<RawEntry>, u64), String> {
    let e = r.endian;
    if offset == 0 {
        return Err("TIFF IFD 偏移为空".to_string());
    }
    let mut entries = Vec::new();
    if !r.bigtiff {
        let mut cb = [0u8; 2];
        r.read_at(offset, &mut cb)?;
        let count = u16_at(&cb, e) as usize;
        if count > 4096 {
            return Err("TIFF IFD 条目过多".to_string());
        }
        let body_len = count * 12 + 4;
        let body = r.read_vec(offset + 2, body_len)?;
        for i in 0..count {
            let p = i * 12;
            let mut field = [0u8; 8];
            field[..4].copy_from_slice(&body[p + 8..p + 12]);
            entries.push(RawEntry {
                tag: u16_at(&body[p..p + 2], e),
                typ: u16_at(&body[p + 2..p + 4], e),
                count: u64::from(u32_at(&body[p + 4..p + 8], e)),
                field,
            });
        }
        let next = u64::from(u32_at(&body[count * 12..count * 12 + 4], e));
        Ok((entries, next))
    } else {
        let mut cb = [0u8; 8];
        r.read_at(offset, &mut cb)?;
        let count = u64_at(&cb, e);
        if count > 4096 {
            return Err("TIFF IFD 条目过多".to_string());
        }
        let count = count as usize;
        let body = r.read_vec(offset + 8, count * 20 + 8)?;
        for i in 0..count {
            let p = i * 20;
            let mut field = [0u8; 8];
            field.copy_from_slice(&body[p + 12..p + 20]);
            entries.push(RawEntry {
                tag: u16_at(&body[p..p + 2], e),
                typ: u16_at(&body[p + 2..p + 4], e),
                count: u64_at(&body[p + 4..p + 12], e),
                field,
            });
        }
        let next = u64_at(&body[count * 20..count * 20 + 8], e);
        Ok((entries, next))
    }
}

fn entry_raw_bytes(r: &mut TiffReader, ent: &RawEntry) -> Result<Vec<u8>, String> {
    let unit = type_size(ent.typ).ok_or_else(|| "TIFF 字段类型不支持".to_string())?;
    let total = (ent.count as usize)
        .checked_mul(unit)
        .ok_or_else(|| "TIFF 字段长度溢出".to_string())?;
    let inline_cap = if r.bigtiff { 8 } else { 4 };
    if total <= inline_cap {
        Ok(ent.field[..total].to_vec())
    } else {
        let off = if r.bigtiff {
            u64_at(&ent.field, r.endian)
        } else {
            u64::from(u32_at(&ent.field[..4], r.endian))
        };
        r.read_vec(off, total)
    }
}

fn entry_u64s(r: &mut TiffReader, ent: &RawEntry) -> Result<Vec<u64>, String> {
    let raw = entry_raw_bytes(r, ent)?;
    let e = r.endian;
    let n = ent.count as usize;
    let mut out = Vec::with_capacity(n);
    match ent.typ {
        1 | 2 | 6 | 7 => out.extend(raw.iter().take(n).map(|&v| u64::from(v))),
        3 | 8 => {
            for i in 0..n {
                out.push(u64::from(u16_at(&raw[i * 2..i * 2 + 2], e)));
            }
        }
        4 | 9 | 13 => {
            for i in 0..n {
                out.push(u64::from(u32_at(&raw[i * 4..i * 4 + 4], e)));
            }
        }
        16 | 17 | 18 => {
            for i in 0..n {
                out.push(u64_at(&raw[i * 8..i * 8 + 8], e));
            }
        }
        5 | 10 => {
            for i in 0..n {
                let num = u32_at(&raw[i * 8..i * 8 + 4], e) as f64;
                let den = u32_at(&raw[i * 8 + 4..i * 8 + 8], e) as f64;
                if den != 0.0 {
                    out.push((num / den).round() as u64);
                }
            }
        }
        _ => return Err("TIFF 字段类型不支持".to_string()),
    }
    Ok(out)
}

fn entry_u16s(r: &mut TiffReader, ent: &RawEntry) -> Result<Vec<u16>, String> {
    entry_u64s(r, ent).map(|v| v.into_iter().map(|x| x.min(u32::MAX as u64) as u16).collect())
}

fn entry_rational(r: &mut TiffReader, ent: &RawEntry) -> Option<f64> {
    let raw = entry_raw_bytes(r, ent).ok()?;
    if raw.len() < 8 {
        return None;
    }
    let e = r.endian;
    let num = u32_at(&raw[0..4], e) as f64;
    let den = u32_at(&raw[4..8], e) as f64;
    if den > 0.0 {
        Some(num / den)
    } else {
        None
    }
}

fn scalar_tag(r: &mut TiffReader, entries: &[RawEntry], tag: u16) -> Option<u64> {
    let ent = entries.iter().find(|x| x.tag == tag)?;
    entry_u64s(r, ent).ok()?.into_iter().next()
}

/// 只读文件头 + IFD，探测主图尺寸与解码所需标签（不读取像素数据）
pub fn probe_file(path: &Path) -> Result<TiffInfo, String> {
    let mut r = TiffReader::new(path)?;
    let mut offset = r.first_ifd_offset()?;
    let mut best: Option<(u64, u64, u32, u32)> = None; // (offset, area, w, h)
    let mut best_reduced = true;
    let mut scanned = 0;
    while offset != 0 && scanned < 32 {
        scanned += 1;
        let (entries, next) = read_ifd_entries(&mut r, offset)?;
        let w = scalar_tag(&mut r, &entries, 256).unwrap_or(0) as u32;
        let h = scalar_tag(&mut r, &entries, 257).unwrap_or(0) as u32;
        let sub = scalar_tag(&mut r, &entries, 254).unwrap_or(0) as u32;
        let reduced = (sub & 1) != 0;
        if w > 0 && h > 0 {
            let area = u64::from(w) * u64::from(h);
            let better = match best {
                None => true,
                Some((_, old_area, _, _)) => match (best_reduced, reduced) {
                    (true, false) => true,
                    (false, true) => false,
                    _ => area > old_area,
                },
            };
            if better {
                best = Some((offset, area, w, h));
                best_reduced = reduced;
            }
        }
        offset = next;
    }
    let (main_off, _, width, height) = best.ok_or_else(|| "TIFF 中没有找到图像".to_string())?;
    let (entries, _) = read_ifd_entries(&mut r, main_off)?;

    let bits_per_sample = entries
        .iter()
        .find(|x| x.tag == 258)
        .and_then(|en| entry_u16s(&mut r, en).ok())
        .unwrap_or_else(|| vec![1]);
    let samples_per_pixel = scalar_tag(&mut r, &entries, 277).unwrap_or(1).clamp(1, 16) as u16;
    let compression = scalar_tag(&mut r, &entries, 259).unwrap_or(1) as u16;
    let photometric = scalar_tag(&mut r, &entries, 262).unwrap_or_else(|| {
        if samples_per_pixel >= 3 {
            2
        } else {
            1
        }
    }) as u16;
    let planar_config = scalar_tag(&mut r, &entries, 284).unwrap_or(1) as u16;
    let predictor = scalar_tag(&mut r, &entries, 317).unwrap_or(1) as u16;
    let orientation = scalar_tag(&mut r, &entries, 274).unwrap_or(1) as u16;
    let rows_per_strip_raw = scalar_tag(&mut r, &entries, 278).unwrap_or(u64::from(height)) as u32;
    let rows_per_strip = if rows_per_strip_raw == 0 || rows_per_strip_raw > height {
        height.max(1)
    } else {
        rows_per_strip_raw
    };
    let strip_offsets = entries
        .iter()
        .find(|x| x.tag == 273)
        .and_then(|en| entry_u64s(&mut r, en).ok())
        .unwrap_or_default();
    let strip_byte_counts = entries
        .iter()
        .find(|x| x.tag == 279)
        .and_then(|en| entry_u64s(&mut r, en).ok())
        .unwrap_or_default();
    let tile_width = scalar_tag(&mut r, &entries, 322).unwrap_or(0) as u32;
    let tile_height = scalar_tag(&mut r, &entries, 323).unwrap_or(0) as u32;
    let tile_offsets = entries
        .iter()
        .find(|x| x.tag == 324)
        .and_then(|en| entry_u64s(&mut r, en).ok())
        .unwrap_or_default();
    let tile_byte_counts = entries
        .iter()
        .find(|x| x.tag == 325)
        .and_then(|en| entry_u64s(&mut r, en).ok())
        .unwrap_or_default();
    let sample_format = entries
        .iter()
        .find(|x| x.tag == 339)
        .and_then(|en| entry_u16s(&mut r, en).ok())
        .unwrap_or_default();
    let extra_samples = entries
        .iter()
        .find(|x| x.tag == 338)
        .and_then(|en| entry_u16s(&mut r, en).ok())
        .unwrap_or_default();
    let colormap = entries
        .iter()
        .find(|x| x.tag == 320)
        .and_then(|en| entry_u16s(&mut r, en).ok());

    // DPI：282/283 是 X/Y 分辨率（RATIONAL），296 是单位（1 无 / 2 英寸 / 3 厘米）
    let unit = scalar_tag(&mut r, &entries, 296).unwrap_or(2);
    let mut dpi = None;
    if unit == 2 || unit == 3 {
        let xr = entries
            .iter()
            .find(|x| x.tag == 282)
            .and_then(|en| entry_rational(&mut r, en));
        let yr = entries
            .iter()
            .find(|x| x.tag == 283)
            .and_then(|en| entry_rational(&mut r, en));
        let conv = |v: f64| -> u32 {
            let v = if unit == 3 { v * 2.54 } else { v };
            v.round().clamp(0.0, 1_000_000.0) as u32
        };
        if let Some(x) = xr {
            let y = yr.unwrap_or(x);
            let (px, py) = (conv(x), conv(y));
            if px > 0 && py > 0 {
                dpi = Some((px, py));
            }
        }
    }

    let icc_profile = entries
        .iter()
        .find(|x| x.tag == 34675)
        .and_then(|en| {
            if ent_size(en) <= 32 * 1024 * 1024 {
                entry_raw_bytes(&mut r, en).ok()
            } else {
                None
            }
        });

    Ok(TiffInfo {
        endian: r.endian,
        bigtiff: r.bigtiff,
        file_len: r.file_len,
        width,
        height,
        bits_per_sample,
        compression,
        photometric,
        samples_per_pixel,
        planar_config,
        predictor,
        orientation,
        sample_format,
        extra_samples,
        dpi,
        rows_per_strip,
        strip_offsets,
        strip_byte_counts,
        tile_width,
        tile_height,
        tile_offsets,
        tile_byte_counts,
        colormap,
        icc_profile,
    })
}

fn ent_size(ent: &RawEntry) -> usize {
    type_size(ent.typ)
        .and_then(|u| (ent.count as usize).checked_mul(u))
        .unwrap_or(usize::MAX)
}

#[derive(Clone, Copy)]
enum PixelMode {
    Rgb8,
    Rgba8,
    Gray8,
    GrayAlpha8,
    Rgb16,
    Rgba16,
    Gray16,
    GrayAlpha16,
}

/// 无压缩 8/16 位 RGB/灰度 TIFF 的按行直读解码器
pub struct TiffFast {
    path: std::path::PathBuf,
    pub info: TiffInfo,
    mode: PixelMode,
    bpp: usize,
    row_bytes: usize,
    width: u32,
    height: u32,
    rows_per_strip: u32,
    strip_offsets: Vec<u64>,
    file_len: u64,
}

impl TiffFast {
    /// 如果该 TIFF 属于可快速直读的类型则返回解码器，否则返回 None（由上层走其它解码路径）
    pub fn from_info(path: &Path, info: TiffInfo) -> Option<Self> {
        if info.compression != 1 {
            return None;
        }
        if info.orientation != 1 {
            return None;
        }
        if info.planar_config != 1 {
            return None;
        }
        if !info.tile_offsets.is_empty() || !info.tile_byte_counts.is_empty() {
            return None;
        }
        if info.strip_offsets.is_empty() {
            return None;
        }
        if !info.sample_format.is_empty() && info.sample_format.iter().any(|&f| f != 1) {
            return None;
        }
        let bits = *info.bits_per_sample.first()?;
        if bits != 8 && bits != 16 {
            return None;
        }
        if info.bits_per_sample.iter().any(|&b| b != bits) {
            return None;
        }
        let spp = info.samples_per_pixel;
        let mode = match (info.photometric, spp, bits) {
            (2, 3, 8) => PixelMode::Rgb8,
            (2, 4, 8) => PixelMode::Rgba8,
            (2, 3, 16) => PixelMode::Rgb16,
            (2, 4, 16) => PixelMode::Rgba16,
            (0 | 1, 1, 8) => PixelMode::Gray8,
            (0 | 1, 2, 8) => PixelMode::GrayAlpha8,
            (0 | 1, 1, 16) => PixelMode::Gray16,
            (0 | 1, 2, 16) => PixelMode::GrayAlpha16,
            _ => return None,
        };
        let width = info.width;
        let height = info.height;
        if width == 0 || height == 0 {
            return None;
        }
        let bpp = (if bits == 16 { 2usize } else { 1 }) * spp as usize;
        let row_bytes = (width as usize).checked_mul(bpp)?;
        let rps = info.rows_per_strip.max(1);
        let need_strips = ((u64::from(height) + u64::from(rps) - 1) / u64::from(rps)) as usize;
        if info.strip_offsets.len() < need_strips
            || (!info.strip_byte_counts.is_empty() && info.strip_byte_counts.len() < need_strips)
        {
            return None;
        }
        Some(Self {
            path: path.to_path_buf(),
            width,
            height,
            mode,
            bpp,
            row_bytes,
            rows_per_strip: rps,
            strip_offsets: info.strip_offsets.clone(),
            file_len: info.file_len,
            info,
        })
    }

    fn row_offset(&self, row: u32) -> Result<u64, String> {
        if row >= self.height {
            return Err("TIFF 行号越界".to_string());
        }
        let rps = u64::from(self.rows_per_strip.max(1));
        let strip = u64::from(row) / rps;
        let within = u64::from(row) % rps;
        let base = *self
            .strip_offsets
            .get(strip as usize)
            .ok_or_else(|| "TIFF strip 索引越界".to_string())?;
        let off = base
            .checked_add(within.saturating_mul(self.row_bytes as u64))
            .ok_or_else(|| "TIFF 行偏移溢出".to_string())?;
        if off.saturating_add(self.row_bytes as u64) > self.file_len {
            return Err("TIFF 行数据超出文件范围".to_string());
        }
        Ok(off)
    }

    fn read_segment(
        &self,
        file: &mut File,
        row: u32,
        x: u32,
        count: u32,
        dst: &mut [u8],
    ) -> Result<(), String> {
        let off = self
            .row_offset(row)?
            .checked_add(u64::from(x) * self.bpp as u64)
            .ok_or_else(|| "TIFF 读取偏移溢出".to_string())?;
        if off + dst.len() as u64 > self.file_len {
            return Err("TIFF 读取区域超出文件范围".to_string());
        }
        file.seek(SeekFrom::Start(off))
            .map_err(|e| format!("TIFF 定位失败：{e}"))?;
        let need = count as usize * self.bpp;
        file.read_exact(&mut dst[..need])
            .map_err(|e| format!("TIFF 读取失败：{e}"))
    }

    #[inline]
    fn pixel_at(&self, row: &[u8], x: u32) -> [u8; 4] {
        let i = x as usize * self.bpp;
        let inv = matches!(self.info.photometric, 0);
        let raw16 = |k: usize| -> u8 {
            let p = i + k * 2;
            let a = row[p];
            let b = row[p + 1];
            match self.info.endian {
                Endian::Little => b,
                Endian::Big => a,
            }
        };
        let hi16 = |k: usize| -> u8 {
            let v = raw16(k);
            if inv {
                255 - v
            } else {
                v
            }
        };
        let b8 = |k: usize| -> u8 {
            let v = row[i + k];
            if inv {
                255 - v
            } else {
                v
            }
        };
        match self.mode {
            PixelMode::Rgb8 => [b8(2), b8(1), b8(0), 255],
            PixelMode::Rgba8 => [b8(2), b8(1), b8(0), row[i + 3]],
            PixelMode::Gray8 => {
                let v = b8(0);
                [v, v, v, 255]
            }
            PixelMode::GrayAlpha8 => {
                let v = b8(0);
                [v, v, v, row[i + 1]]
            }
            PixelMode::Rgb16 => [hi16(2), hi16(1), hi16(0), 255],
            PixelMode::Rgba16 => [hi16(2), hi16(1), hi16(0), raw16(3)],
            PixelMode::Gray16 => {
                let v = hi16(0);
                [v, v, v, 255]
            }
            PixelMode::GrayAlpha16 => {
                let v = hi16(0);
                [v, v, v, raw16(1)]
            }
        }
    }

    fn convert_row_to_bgra(&self, row: &[u8], count: u32, out: &mut [u8]) {
        for x in 0..count {
            let p = self.pixel_at(row, x);
            let d = x as usize * 4;
            out[d..d + 4].copy_from_slice(&p);
        }
    }

    /// 整图快速概览（最多 2×2 采样/输出像素，读盘量远小于整图）
    pub fn overview(&self, out_w: u32, out_h: u32) -> Result<(Vec<u8>, u32, u32), String> {
        self.decode_region_samples(0, 0, self.width, self.height, out_w, out_h, 2)
    }

    /// 按需解码源区域 (rx,ry,rw,rh) 并缩放到 ow × oh，输出 BGRA
    pub fn decode_region(
        &self,
        rx: u32,
        ry: u32,
        rw: u32,
        rh: u32,
        ow: u32,
        oh: u32,
    ) -> Result<(Vec<u8>, u32, u32), String> {
        self.decode_region_samples(rx, ry, rw, rh, ow, oh, 4)
    }

    #[allow(clippy::too_many_arguments)]
    fn decode_region_samples(
        &self,
        rx: u32,
        ry: u32,
        rw: u32,
        rh: u32,
        want_ow: u32,
        want_oh: u32,
        max_samples: usize,
    ) -> Result<(Vec<u8>, u32, u32), String> {
        let rx = rx.min(self.width.saturating_sub(1));
        let ry = ry.min(self.height.saturating_sub(1));
        let rw = rw.min(self.width - rx).max(1);
        let rh = rh.min(self.height - ry).max(1);
        let ow = want_ow.clamp(1, rw);
        let oh = want_oh.clamp(1, rh);
        let mut file = File::open(&self.path).map_err(|e| format!("TIFF 打开失败：{e}"))?;
        let mut out = vec![0u8; ow as usize * oh as usize * 4];

        if ow == rw && oh == rh {
            // 1:1 直接逐行拷贝可见区域
            let mut row_buf = vec![0u8; rw as usize * self.bpp];
            for y in 0..rh {
                self.read_segment(&mut file, ry + y, rx, rw, &mut row_buf)?;
                let d = y as usize * ow as usize * 4;
                self.convert_row_to_bgra(&row_buf, rw, &mut out[d..d + ow as usize * 4]);
            }
            return Ok((out, ow, oh));
        }

        // 预计算每个输出列要采样的源列位置（每轴最多 max_samples 个采样点）
        let mut x_specs: Vec<([u32; 4], u8)> = vec![([0; 4], 0); ow as usize];
        for ox in 0..ow {
            let start = u64::from(ox) * u64::from(rw) / u64::from(ow);
            let mut end = u64::from(ox + 1) * u64::from(rw) / u64::from(ow);
            if end <= start {
                end = start + 1;
            }
            let end = end.min(u64::from(rw));
            let (pos, n) = sample_positions(start as u32, end as u32, max_samples);
            x_specs[ox as usize] = (pos, n as u8);
        }

        let mut sum_r = vec![0u32; ow as usize];
        let mut sum_g = vec![0u32; ow as usize];
        let mut sum_b = vec![0u32; ow as usize];
        let mut sum_a = vec![0u32; ow as usize];
        let mut sum_n = vec![0u32; ow as usize];
        let mut row_buf = vec![0u8; rw as usize * self.bpp];
        let mut y_specs: Vec<([u32; 4], u8)> = Vec::with_capacity(oh as usize);

        for oy in 0..oh {
            let start = u64::from(oy) * u64::from(rh) / u64::from(oh);
            let mut end = u64::from(oy + 1) * u64::from(rh) / u64::from(oh);
            if end <= start {
                end = start + 1;
            }
            let end = end.min(u64::from(rh));
            let (pos, n) = sample_positions(start as u32, end as u32, max_samples);
            y_specs.clear();
            y_specs.push((pos, n as u8));

            sum_r.fill(0);
            sum_g.fill(0);
            sum_b.fill(0);
            sum_a.fill(0);
            sum_n.fill(0);
            for &(pos, n) in y_specs.iter() {
                for k in 0..n as usize {
                    let sy = ry + pos[k];
                    self.read_segment(&mut file, sy, rx, rw, &mut row_buf)?;
                    for ox in 0..ow {
                        let (xs, xn) = x_specs[ox as usize];
                        for j in 0..xn as usize {
                            let px = self.pixel_at(&row_buf, xs[j]);
                            sum_r[ox as usize] += u32::from(px[2]);
                            sum_g[ox as usize] += u32::from(px[1]);
                            sum_b[ox as usize] += u32::from(px[0]);
                            sum_a[ox as usize] += u32::from(px[3]);
                            sum_n[ox as usize] += 1;
                        }
                    }
                }
            }
            let base = oy as usize * ow as usize * 4;
            for ox in 0..ow as usize {
                let n = sum_n[ox].max(1);
                let d = base + ox * 4;
                out[d] = ((sum_b[ox] + n / 2) / n).min(255) as u8;
                out[d + 1] = ((sum_g[ox] + n / 2) / n).min(255) as u8;
                out[d + 2] = ((sum_r[ox] + n / 2) / n).min(255) as u8;
                out[d + 3] = ((sum_a[ox] + n / 2) / n).min(255) as u8;
            }
        }
        Ok((out, ow, oh))
    }
}

/// 在 [start, end) 区间内取最多 max_samples 个采样点；区间很短时全取
fn sample_positions(start: u32, end: u32, max_samples: usize) -> ([u32; 4], usize) {
    let len = end.saturating_sub(start);
    let mut out = [0u32; 4];
    if len == 0 || max_samples == 0 {
        out[0] = start;
        return (out, 1);
    }
    let k = max_samples.min(4);
    if len as usize <= k {
        for i in 0..len as usize {
            out[i] = start + i as u32;
        }
        return (out, len as usize);
    }
    for i in 0..k {
        out[i] = start + ((2 * i + 1) as u64 * u64::from(len) / (2 * k) as u64) as u32;
    }
    (out, k)
}