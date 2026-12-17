//! 极简 ZIP 写入器：只依赖项目已有的 flate2，用来生成 DOCX / XLSX / PPTX。
//! 这些 OOXML 包都很小，不需要引入完整 zip 依赖，避免增大安装包体积。

use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::io::Write;

struct Entry {
    name: String,
    method: u16,
    crc: u32,
    csize: u32,
    usize_: u32,
    offset: u32,
}

pub struct ZipBuilder {
    data: Vec<u8>,
    entries: Vec<Entry>,
}

impl ZipBuilder {
    pub fn new() -> Self {
        Self {
            data: Vec::new(),
            entries: Vec::new(),
        }
    }

    /// 文本/XML 一律 deflate 压缩
    pub fn add_deflate(&mut self, name: &str, bytes: &[u8]) {
        self.add(name, bytes, true);
    }

    /// 已压缩媒体（PNG/JPEG）直接存储，避免二次压缩浪费 CPU
    pub fn add_store(&mut self, name: &str, bytes: &[u8]) {
        self.add(name, bytes, false);
    }

    fn add(&mut self, name: &str, bytes: &[u8], compress: bool) {
        let offset = self.data.len() as u32;
        let crc = crc32(bytes);
        let (method, body): (u16, Vec<u8>) = if compress {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::new(6));
            if enc.write_all(bytes).is_ok() {
                match enc.finish() {
                    Ok(v) if v.len() < bytes.len() => (8, v),
                    _ => (0, bytes.to_vec()),
                }
            } else {
                (0, bytes.to_vec())
            }
        } else {
            (0, bytes.to_vec())
        };
        let name_bytes = name.as_bytes();
        let (dos_time, dos_date) = dos_now();
        push_u32(&mut self.data, 0x04034b50);
        push_u16(&mut self.data, 20);
        push_u16(&mut self.data, 0x0800); // UTF-8
        push_u16(&mut self.data, method);
        push_u16(&mut self.data, dos_time);
        push_u16(&mut self.data, dos_date);
        push_u32(&mut self.data, crc);
        push_u32(&mut self.data, body.len() as u32);
        push_u32(&mut self.data, bytes.len() as u32);
        push_u16(&mut self.data, name_bytes.len() as u16);
        push_u16(&mut self.data, 0);
        self.data.extend_from_slice(name_bytes);
        self.data.extend_from_slice(&body);
        self.entries.push(Entry {
            name: name.to_string(),
            method,
            crc,
            csize: body.len() as u32,
            usize_: bytes.len() as u32,
            offset,
        });
    }

    pub fn finish(mut self) -> Vec<u8> {
        let cd_offset = self.data.len() as u32;
        let (dos_time, dos_date) = dos_now();
        for e in &self.entries {
            let name_bytes = e.name.as_bytes();
            push_u32(&mut self.data, 0x02014b50);
            push_u16(&mut self.data, 20);
            push_u16(&mut self.data, 20);
            push_u16(&mut self.data, 0x0800);
            push_u16(&mut self.data, e.method);
            push_u16(&mut self.data, dos_time);
            push_u16(&mut self.data, dos_date);
            push_u32(&mut self.data, e.crc);
            push_u32(&mut self.data, e.csize);
            push_u32(&mut self.data, e.usize_);
            push_u16(&mut self.data, name_bytes.len() as u16);
            push_u16(&mut self.data, 0); // extra
            push_u16(&mut self.data, 0); // comment
            push_u16(&mut self.data, 0); // disk
            push_u16(&mut self.data, 0); // internal attrs
            push_u32(&mut self.data, 0); // external attrs
            push_u32(&mut self.data, e.offset);
            self.data.extend_from_slice(name_bytes);
        }
        let cd_size = self.data.len() as u32 - cd_offset;
        push_u32(&mut self.data, 0x06054b50);
        push_u16(&mut self.data, 0);
        push_u16(&mut self.data, 0);
        push_u16(&mut self.data, self.entries.len() as u16);
        push_u16(&mut self.data, self.entries.len() as u16);
        push_u32(&mut self.data, cd_size);
        push_u32(&mut self.data, cd_offset);
        push_u16(&mut self.data, 0);
        self.data
    }
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn dos_now() -> (u16, u16) {
    // 不依赖 chrono：用固定合法时间（2026-01-01 12:00:00），ZIP 只关心合法范围
    let time = (12 << 11) | (0 << 5) | 0;
    let date = ((2026 - 1980) << 9) | (1 << 5) | 1;
    (time, date)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}