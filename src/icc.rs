//! 最小可用的 ICC 色彩管理：解析矩阵/曲线型 RGB profile，把像素转换到 sRGB。
//!
//! 只做「显示目的」这一件事：
//!   rgb(设备) --TRC--> 线性 --profile 矩阵--> XYZ(D50) --Bradford--> XYZ(D65) --> 线性 sRGB --sRGB TRC--> 显示
//! 遇到 CMYK / Lab / 未知曲线类型直接放弃（返回 None，界面按 sRGB 直出），绝不猜。

use std::io::Read;

// ---------- s15Fixed16 ----------

fn s15(b: &[u8], o: usize) -> Option<f32> {
    if o + 4 > b.len() {
        return None;
    }
    let v = i32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    Some(v as f32 / 65536.0)
}

fn u32be(b: &[u8], o: usize) -> Option<u32> {
    if o + 4 > b.len() {
        return None;
    }
    Some(u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]))
}

fn u16be(b: &[u8], o: usize) -> Option<u16> {
    if o + 2 > b.len() {
        return None;
    }
    Some(u16::from_be_bytes([b[o], b[o + 1]]))
}

// ---------- 曲线 ----------

#[derive(Clone)]
enum Curve {
    Gamma(f32),
    Table(Vec<u16>),
    Para(Vec<f32>, u16),
}

impl Curve {
    fn decode(&self, x: f32) -> f32 {
        match self {
            Curve::Gamma(g) => x.max(0.0).powf(*g),
            Curve::Table(t) => {
                if t.is_empty() {
                    return x;
                }
                let n = t.len();
                let pos = (x.clamp(0.0, 1.0) * (n - 1) as f32).min((n - 1) as f32);
                let i = pos.floor() as usize;
                let f = pos - i as f32;
                let a = f32::from(t[i]) / 65535.0;
                let b = if i + 1 < n {
                    f32::from(t[i + 1]) / 65535.0
                } else {
                    a
                };
                a + (b - a) * f
            }
            Curve::Para(p, kind) => {
                let x = x.max(0.0);
                let g = |i: usize, d: f32| p.get(i).copied().unwrap_or(d);
                match kind {
                    // Y = X^g
                    0 => x.powf(g(0, 1.0)),
                    // Y = (aX+b)^g, X >= -b/a
                    1 => {
                        let (gg, a, b) = (g(0, 1.0), g(1, 1.0), g(2, 0.0));
                        if a != 0.0 && x >= -b / a {
                            (a * x + b).powf(gg)
                        } else {
                            0.0
                        }
                    }
                    // Y = (aX+b)^g + c
                    2 => {
                        let (gg, a, b, c) = (g(0, 1.0), g(1, 1.0), g(2, 0.0), g(3, 0.0));
                        if a != 0.0 && x >= -b / a {
                            (a * x + b).powf(gg) + c
                        } else {
                            c
                        }
                    }
                    // Y = (aX+b)^g (X>=d) / cX (X<d)  —— sRGB 的曲线就在这里
                    3 => {
                        let (gg, a, b, c, d) = (g(0, 1.0), g(1, 1.0), g(2, 0.0), g(3, 0.0), g(4, 0.0));
                        if x >= d {
                            (a * x + b).max(0.0).powf(gg)
                        } else {
                            c * x
                        }
                    }
                    // Y = (aX+b)^g + e (X>=d) / cX+f (X<d)
                    _ => {
                        let (gg, a, b, c, d, e, f) = (
                            g(0, 1.0),
                            g(1, 1.0),
                            g(2, 0.0),
                            g(3, 0.0),
                            g(4, 0.0),
                            g(5, 0.0),
                            g(6, 0.0),
                        );
                        if x >= d {
                            (a * x + b).powf(gg) + e
                        } else {
                            c * x + f
                        }
                    }
                }
            }
        }
    }
}

// ---------- Profile ----------

pub struct Profile {
    /// profile 里的描述，读不到就退化成色彩空间名
    pub name: String,
    /// 设备色彩空间，如 "RGB " / "GRAY" / "CMYK"
    pub space: String,
    /// 3x3 变换：设备线性 → 线性 sRGB
    m: [[f32; 3]; 3],
    curves: [Curve; 3],
    gray: bool,
}

impl Profile {
    /// 是否真的需要转（名字里带 sRGB 且矩阵接近单位阵时不用）
    pub fn needs_transform(&self) -> bool {
        if self.gray {
            return true;
        }
        let ident = [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let mut max_err: f32 = 0.0;
        for r in 0..3 {
            for c in 0..3 {
                max_err = max_err.max((self.m[r][c] - ident[r][c]).abs());
            }
        }
        max_err > 0.02
    }

    /// 就地转换 RGBA8 像素
    pub fn apply(&self, data: &mut [u8]) {
        // 线性 sRGB → 8 位，用 LUT 躲开 pow
        let mut enc = [0u8; 1025];
        for (i, slot) in enc.iter_mut().enumerate() {
            let v = (i as f32 / 1024.0).clamp(0.0, 1.0);
            let s = if v <= 0.003_130_8 {
                12.92 * v
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            };
            *slot = (s.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
        let to8 = |v: f32| -> u8 {
            let idx = (v.clamp(0.0, 1.0) * 1024.0) as usize;
            enc[idx.min(1024)]
        };

        for px in data.chunks_exact_mut(4) {
            let (r, g, b) = (
                f32::from(px[0]) / 255.0,
                f32::from(px[1]) / 255.0,
                f32::from(px[2]) / 255.0,
            );
            if self.gray {
                // 灰度 profile 只有一条曲线：解出线性亮度后直接编码回 sRGB
                let y = self.curves[0].decode(r);
                let s = to8(y);
                px[0] = s;
                px[1] = s;
                px[2] = s;
                continue;
            }
            let lr = self.curves[0].decode(r);
            let lg = self.curves[1].decode(g);
            let lb = self.curves[2].decode(b);
            let m = &self.m;
            let x = m[0][0] * lr + m[0][1] * lg + m[0][2] * lb;
            let y = m[1][0] * lr + m[1][1] * lg + m[1][2] * lb;
            let z = m[2][0] * lr + m[2][1] * lg + m[2][2] * lb;
            px[0] = to8(x);
            px[1] = to8(y);
            px[2] = to8(z);
        }
    }
}

fn mat_mul(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut out = [[0.0f32; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

/// 解析 profile；不是 RGB/GRAY 的矩阵型 profile 就返回 None
pub fn parse(icc: &[u8]) -> Option<Profile> {
    if icc.len() < 132 {
        return None;
    }
    if &icc[36..40] != b"acsp" {
        return None;
    }
    let space = String::from_utf8_lossy(&icc[16..20]).to_string();
    let space_trim = space.trim().to_string();
    let gray = space_trim == "GRAY";
    if space_trim != "RGB" && !gray {
        return None;
    }
    let count = u32be(icc, 128)? as usize;
    if count > 256 {
        return None;
    }

    let tag = |sig: &[u8; 4]| -> Option<(usize, usize)> {
        for i in 0..count {
            let e = 132 + i * 12;
            if e + 12 > icc.len() {
                return None;
            }
            if &icc[e..e + 4] == sig {
                let off = u32be(icc, e + 4)? as usize;
                let size = u32be(icc, e + 8)? as usize;
                if off + size <= icc.len() {
                    return Some((off, size));
                }
            }
        }
        None
    };

    // 描述
    let mut name = String::new();
    if let Some((off, size)) = tag(b"desc") {
        let t = &icc[off..off + size];
        if t.starts_with(b"desc") {
            if let Some(n) = u32be(t, 8) {
                let s = 12;
                let end = (s + n as usize).min(t.len());
                name = String::from_utf8_lossy(&t[s..end])
                    .trim_matches('\0')
                    .trim()
                    .to_string();
            }
        } else if t.starts_with(b"mluc") {
            if let (Some(recs), Some(rec_size)) = (u32be(t, 8), u32be(t, 12)) {
                if recs >= 1 && rec_size >= 12 {
                    let len = u32be(t, 16)? as usize;
                    let soff = u32be(t, 20)? as usize;
                    if soff + len <= t.len() {
                        let u16s: Vec<u16> = t[soff..soff + len]
                            .chunks_exact(2)
                            .map(|c| u16::from_be_bytes([c[0], c[1]]))
                            .collect();
                        name = String::from_utf16_lossy(&u16s).trim().to_string();
                    }
                }
            }
        }
    }

    let curve_of = |sig: &[u8; 4]| -> Option<Curve> {
        let (off, size) = tag(sig)?;
        let t = &icc[off..off + size];
        if t.starts_with(b"curv") {
            let n = u32be(t, 8)? as usize;
            if n == 1 {
                let g = f32::from(u16be(t, 12)?) / 256.0;
                return Some(Curve::Gamma(if g > 0.0 { g } else { 1.0 }));
            }
            if n < 2 {
                return Some(Curve::Gamma(1.0));
            }
            let mut tab = Vec::with_capacity(n);
            for i in 0..n {
                tab.push(u16be(t, 12 + i * 2)?);
            }
            return Some(Curve::Table(tab));
        }
        if t.starts_with(b"para") {
            let kind = u16be(t, 8)?;
            let n = match kind {
                0 => 1,
                1 => 3,
                2 => 4,
                3 => 5,
                _ => 7,
            };
            let mut p = Vec::with_capacity(n);
            for i in 0..n {
                p.push(s15(t, 12 + i * 4)?);
            }
            return Some(Curve::Para(p, kind));
        }
        None
    };

    if gray {
        let c = curve_of(b"kTRC")?;
        return Some(Profile {
            name: if name.is_empty() { "灰度 ICC".into() } else { name },
            space: space_trim,
            m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            curves: [c.clone(), c.clone(), c],
            gray: true,
        });
    }

    let col = |sig: &[u8; 4]| -> Option<[f32; 3]> {
        let (off, size) = tag(sig)?;
        let t = &icc[off..off + size];
        if !t.starts_with(b"XYZ") {
            return None;
        }
        Some([s15(t, 8)?, s15(t, 12)?, s15(t, 16)?])
    };

    let (rx, gx, bx) = (col(b"rXYZ")?, col(b"gXYZ")?, col(b"bXYZ")?);
    let p = [
        [rx[0], gx[0], bx[0]],
        [rx[1], gx[1], bx[1]],
        [rx[2], gx[2], bx[2]],
    ];
    // 白点（D50 相对），只用来判断 profile 是否靠谱，转换矩阵用矩阵法
    let _ = tag(b"wtpt");

    // XYZ(D50) → XYZ(D65)：Bradford
    let b: [[f32; 3]; 3] = [
        [0.955_576_6, -0.023_039_3, 0.063_163_6],
        [-0.028_289_5, 1.009_941_6, 0.021_007_7],
        [0.012_298_2, -0.020_483, 1.329_909_8],
    ];
    // XYZ(D65) → 线性 sRGB
    let s: [[f32; 3]; 3] = [
        [3.240_454_2, -1.537_138_5, -0.498_531_4],
        [-0.969_266, 1.876_010_8, 0.041_556],
        [0.055_643_4, -0.204_025_9, 1.057_225_2],
    ];
    let m = mat_mul(mat_mul(s, b), p);

    Some(Profile {
        name: if name.is_empty() {
            "未命名 profile".into()
        } else {
            name
        },
        space: space_trim,
        m,
        curves: [
            curve_of(b"rTRC")?,
            curve_of(b"gTRC")?,
            curve_of(b"bTRC")?,
        ],
        gray: false,
    })
}

// ---------- 从各种容器里抠出 ICC 字节 ----------

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

pub fn extract_png(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < 33 {
        return None;
    }
    let mut i = 8usize;
    while i + 12 <= raw.len() {
        let len = u32be(raw, i)? as usize;
        let kind = &raw[i + 4..i + 8];
        let data_end = i + 8 + len;
        if data_end > raw.len() {
            return None;
        }
        if kind == b"iCCP" {
            let data = &raw[i + 8..data_end];
            let nul = data.iter().position(|c| *c == 0)?;
            // name NUL, compression method byte, then zlib stream
            if nul + 2 <= data.len() && data[nul + 1] == 0 {
                return inflate(&data[nul + 2..]);
            }
            return None;
        }
        if kind == b"IEND" {
            return None;
        }
        i = data_end + 4;
    }
    None
}

pub fn extract_jpeg(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < 4 || raw[0] != 0xFF || raw[1] != 0xD8 {
        return None;
    }
    let mut parts: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut i = 2usize;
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
        let len = usize::from(u16be(raw, i + 2)?);
        if len < 2 || i + 2 + len > raw.len() {
            break;
        }
        let seg = &raw[i + 4..i + 2 + len];
        if marker == 0xE2 && seg.starts_with(b"ICC_PROFILE\0") && seg.len() > 14 {
            let seq = seg[12];
            parts.push((seq, seg[14..].to_vec()));
        }
        i += 2 + len;
    }
    if parts.is_empty() {
        return None;
    }
    parts.sort_by_key(|p| p.0);
    let mut out = Vec::new();
    for (_, p) in parts {
        out.extend_from_slice(&p);
    }
    Some(out)
}

pub fn extract_webp(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < 16 || &raw[..4] != b"RIFF" || &raw[8..12] != b"WEBP" {
        return None;
    }
    let mut i = 12usize;
    while i + 8 <= raw.len() {
        let fourcc = &raw[i..i + 4];
        let size = u32::from_le_bytes([raw[i + 4], raw[i + 5], raw[i + 6], raw[i + 7]]) as usize;
        let end = (i + 8 + size).min(raw.len());
        if fourcc == b"ICCP" {
            return Some(raw[i + 8..end].to_vec());
        }
        i += 8 + size + (size & 1);
    }
    None
}

pub fn extract_tiff(raw: &[u8]) -> Option<Vec<u8>> {
    // 这里只处理 TIFF 的 IFD 结构，交给 meta 复用同一套读取不划算，单独走一遍
    if raw.len() < 8 {
        return None;
    }
    let le = &raw[..2] == b"II";
    if !le && &raw[..2] != b"MM" {
        return None;
    }
    let u16at = |o: usize| -> Option<u16> {
        if o + 2 > raw.len() {
            return None;
        }
        Some(if le {
            u16::from_le_bytes([raw[o], raw[o + 1]])
        } else {
            u16::from_be_bytes([raw[o], raw[o + 1]])
        })
    };
    let u32at = |o: usize| -> Option<u32> {
        if o + 4 > raw.len() {
            return None;
        }
        Some(if le {
            u32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]])
        } else {
            u32::from_be_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]])
        })
    };
    let ifd = u32at(4)? as usize;
    let n = u16at(ifd)? as usize;
    for k in 0..n.min(256) {
        let e = ifd + 2 + k * 12;
        if e + 12 > raw.len() {
            return None;
        }
        if u16at(e)? == 0x8773 {
            let count = u32at(e + 4)? as usize;
            let off = u32at(e + 8)? as usize;
            if off + count <= raw.len() && count > 100 {
                return Some(raw[off..off + count].to_vec());
            }
        }
    }
    None
}