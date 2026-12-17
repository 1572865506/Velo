//! 格式转换：当前支持 PDF → Word (.docx) / Excel (.xlsx) / PowerPoint (.pptx)。
//! 三种格式都使用原生 OOXML 对象表达文字、表格和图片，保持可编辑性。

mod docx;
mod extract;
mod pptx;
mod xlsx;
mod zip;

use extract::ExtractedDoc;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Docx,
    Xlsx,
    Pptx,
}

impl Target {
    pub fn ext(self) -> &'static str {
        match self {
            Target::Docx => "docx",
            Target::Xlsx => "xlsx",
            Target::Pptx => "pptx",
        }
    }
    pub fn short_label(self) -> &'static str {
        match self {
            Target::Docx => "Word",
            Target::Xlsx => "Excel",
            Target::Pptx => "PowerPoint",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Target::Docx => "Word 文档 (.docx)",
            Target::Xlsx => "Excel 工作簿 (.xlsx)",
            Target::Pptx => "PowerPoint 演示文稿 (.pptx)",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ConvertStats {
    pub pages: usize,
    pub chars: usize,
    pub images: usize,
    pub tables: usize,
    pub bytes: usize,
}

/// 根据源文件名生成转换后的建议文件名（保存对话框默认值）
pub fn suggested_name(source: &Path, target: Target) -> String {
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    format!("{stem}.{}", target.ext())
}

pub fn convert_pdf(source: &Path, dest: &Path, target: Target) -> Result<ConvertStats, String> {
    if !source.is_file() {
        return Err("源文件不存在".to_string());
    }
    let doc = extract::extract_pdf(source)?;
    let title = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Velo 转换文档");
    let bytes = match target {
        Target::Docx => docx::build_docx(&doc, title),
        Target::Xlsx => xlsx::build_xlsx(&doc, title),
        Target::Pptx => pptx::build_pptx(&doc, title),
    };
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
        }
    }
    std::fs::write(dest, &bytes).map_err(|e| format!("写入输出文件失败：{e}"))?;
    Ok(stats_from(&doc, bytes.len()))
}

fn stats_from(doc: &ExtractedDoc, bytes: usize) -> ConvertStats {
    ConvertStats {
        pages: doc.pages.len(),
        chars: doc.chars,
        images: doc.images,
        tables: doc.tables,
        bytes,
    }
}

/// 供转换完成后做路径去重（同目录同名时加序号），不影响正常保存
pub fn unique_fallback_path(dest: &Path) -> PathBuf {
    if !dest.exists() {
        return dest.to_path_buf();
    }
    let stem = dest
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = dest.extension().and_then(|e| e.to_str()).unwrap_or("");
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    for i in 1..1000 {
        let name = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let p = parent.join(name);
        if !p.exists() {
            return p;
        }
    }
    dest.to_path_buf()
}

/// XML 文本/属性转义：同时过滤 XML 1.0 不允许的控制字符，避免 Office 报文件损坏
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && c != '\t' && c != '\n' && c != '\r' => {}
            c if c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}