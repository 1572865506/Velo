//! PDF 页面结构提取：使用项目内置的 PDFium 读取文字字符、图片对象、矢量路径，
//! 再根据坐标还原文本行、段落与表格网格，供 DOCX / XLSX / PPTX 三类导出器共用。

use pdfium_render::prelude::{
    PdfColor, PdfDocument, PdfFontWeight, PdfPageObject, PdfPageObjectCommon,
    PdfPageObjectsCommon, PdfPathFillMode,
};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Glyph {
    pub ch: char,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub size: f32,
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub color: [u8; 3],
}

#[derive(Clone, Debug)]
pub struct TextRun {
    pub text: String,
    pub font: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub color: [u8; 3],
}

#[derive(Clone, Debug)]
pub struct LineCell {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub runs: Vec<TextRun>,
}

#[derive(Clone, Debug)]
pub struct TextLine {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub runs: Vec<TextRun>,
    /// 按较大水平空隙切分后的单元格片段（无边框表格识别和 Excel 列对齐使用）
    pub cells: Vec<LineCell>,
}

impl TextLine {
    pub fn text(&self) -> String {
        runs_text(&self.runs)
    }
    pub fn max_size(&self) -> f32 {
        self.runs
            .iter()
            .map(|r| r.size)
            .fold(0.0_f32, f32::max)
            .max(1.0)
    }
}

#[derive(Clone, Debug)]
pub struct ImageItem {
    pub data: Vec<u8>, // PNG
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub px_w: u32,
    pub px_h: u32,
}

#[derive(Clone, Debug)]
pub struct ShapeItem {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub fill: Option<[u8; 3]>,
    pub stroke: Option<[u8; 3]>,
    /// 细线形状：水平线 / 垂直线，用于 PPT 还原简单边框或分隔线
    pub line: Option<bool>, // Some(true)=horizontal, Some(false)=vertical
}

#[derive(Clone, Debug)]
pub struct TableCell {
    pub row: usize,
    pub col: usize,
    pub row_span: usize,
    pub col_span: usize,
    /// 每个段落（一行文字）由若干带样式的 run 组成
    pub paragraphs: Vec<Vec<TextRun>>,
}

impl TableCell {
    pub fn plain_text(&self) -> String {
        self.paragraphs
            .iter()
            .map(|p| runs_text(p))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Clone, Debug)]
pub struct Table {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// 绝对坐标的列边界（长度 = 列数 + 1）
    pub xs: Vec<f32>,
    /// 绝对坐标的行边界（长度 = 行数 + 1）
    pub ys: Vec<f32>,
    pub cells: Vec<TableCell>,
}

impl Table {
    pub fn rows(&self) -> usize {
        self.ys.len().saturating_sub(1)
    }
    pub fn cols(&self) -> usize {
        self.xs.len().saturating_sub(1)
    }
    pub fn cell_at(&self, row: usize, col: usize) -> Option<&TableCell> {
        self.cells.iter().find(|c| c.row == row && c.col == col)
    }
}

#[derive(Clone, Debug)]
pub enum Block {
    Text(TextLine),
    Image(ImageItem),
    Table(Table),
}

impl Block {
    pub fn top(&self) -> f32 {
        match self {
            Block::Text(l) => l.y0,
            Block::Image(im) => im.y,
            Block::Table(t) => t.y,
        }
    }
    pub fn left(&self) -> f32 {
        match self {
            Block::Text(l) => l.x0,
            Block::Image(im) => im.x,
            Block::Table(t) => t.x,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Page {
    pub width: f32,
    pub height: f32,
    pub blocks: Vec<Block>,
    pub shapes: Vec<ShapeItem>,
}

#[derive(Clone, Debug, Default)]
pub struct ExtractedDoc {
    pub pages: Vec<Page>,
    pub chars: usize,
    pub images: usize,
    pub tables: usize,
}

pub fn runs_text(runs: &[TextRun]) -> String {
    runs.iter().map(|r| r.text.as_str()).collect::<String>()
}

pub fn extract_pdf(path: &Path) -> Result<ExtractedDoc, String> {
    let _guard = crate::pdf::lock_pdfium_shared();
    let pdfium = crate::pdf::pdfium_shared()?;
    let doc = pdfium.load_pdf_from_file(path, None).map_err(|e| {
        let s = e.to_string();
        if s.to_lowercase().contains("password") || s.to_lowercase().contains("security") {
            "PDF 已加密，需要密码才能转换（当前版本暂不支持输入密码）".to_string()
        } else {
            format!("PDF 打开失败：{e}")
        }
    })?;
    let page_count = doc.pages().len();
    if page_count == 0 {
        return Err("PDF 文档没有页面".to_string());
    }
    let mut out = ExtractedDoc::default();
    for pi in 0..page_count {
        let page = doc
            .pages()
            .get(pi)
            .map_err(|e| format!("读取第 {} 页失败：{e}", pi + 1))?;
        let width = page.width().value.max(1.0);
        let height = page.height().value.max(1.0);
        let mut images: Vec<ImageItem> = Vec::new();
        let mut shapes: Vec<ShapeItem> = Vec::new();
        let mut h_segs: Vec<(f32, f32, f32)> = Vec::new(); // (y, x0, x1)
        let mut v_segs: Vec<(f32, f32, f32)> = Vec::new(); // (x, y0, y1)

        for obj in page.objects().iter() {
            collect_object(
                obj,
                &doc,
                height,
                &mut images,
                &mut shapes,
                &mut h_segs,
                &mut v_segs,
                0,
            );
        }
        images.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal));
        h_segs = merge_segments(h_segs);
        v_segs = merge_segments(v_segs);

        let mut glyphs: Vec<Glyph> = Vec::new();
        if let Ok(text) = page.text() {
            for ch in text.chars().iter() {
                let Some(c) = ch.unicode_char() else {
                    continue;
                };
                if c == '\r' || c == '\n' || c == '\0' || c == '\u{feff}' {
                    continue;
                }
                let Ok(b) = ch.loose_bounds() else {
                    continue;
                };
                let left = b.left().value.min(b.right().value).clamp(0.0, width);
                let right = b.left().value.max(b.right().value).clamp(0.0, width);
                let top_pdf = b.top().value.max(b.bottom().value);
                let bot_pdf = b.top().value.min(b.bottom().value);
                let top = (height - top_pdf).clamp(0.0, height);
                let bottom = (height - bot_pdf).clamp(0.0, height);
                if right - left <= 0.1 && c.is_whitespace() {
                    continue;
                }
                if bottom - top <= 0.2 && c.is_whitespace() {
                    continue;
                }
                let size = ch.scaled_font_size().value.max(4.0).min(height);
                let font = clean_font_name(&ch.font_name());
                let bold = font_is_bold(&font, ch.font_weight());
                let italic = ch.font_is_italic() || font.to_lowercase().contains("italic") || font.to_lowercase().contains("oblique");
                let color = ch.fill_color().map(color_rgb).unwrap_or([20, 20, 20]);
                glyphs.push(Glyph {
                    ch: c,
                    x0: left,
                    y0: top,
                    x1: right.max(left + 0.3),
                    y1: bottom.max(top + 0.5),
                    size,
                    font,
                    bold,
                    italic,
                    color,
                });
            }
        }
        out.chars += glyphs.len();

        let mut consumed = vec![false; glyphs.len()];
        let mut tables = detect_bordered_tables(
            width,
            height,
            &glyphs,
            &h_segs,
            &v_segs,
            &mut consumed,
        );

        // 剩余文字先构建成行，再尝试识别无边框表格
        let remaining: Vec<Glyph> = glyphs
            .iter()
            .enumerate()
            .filter(|(i, _)| !consumed[*i])
            .map(|(_, g)| g.clone())
            .collect();
        let raw_lines = build_lines(&remaining, width);
        let (borderless, line_keep) = detect_borderless_tables(&raw_lines, width, height);
        for t in borderless {
            tables.push(t);
        }
        let mut lines: Vec<TextLine> = raw_lines
            .into_iter()
            .enumerate()
            .filter(|(i, _)| line_keep.get(*i).copied().unwrap_or(true))
            .map(|(_, l)| l)
            .collect();
        lines.retain(|l| !l.text().trim().is_empty());

        let mut blocks: Vec<Block> = Vec::new();
        for l in lines {
            blocks.push(Block::Text(l));
        }
        for t in tables.iter() {
            blocks.push(Block::Table(t.clone()));
        }
        for im in images.iter() {
            blocks.push(Block::Image(im.clone()));
        }
        // 过滤完全覆盖整页的白色背景形状，避免 PPT 里多出一张大白块
        let shapes: Vec<ShapeItem> = shapes
            .into_iter()
            .filter(|s| !(s.w > width * 0.97 && s.h > height * 0.97 && s.fill.is_some_and(|c| c[0] > 245 && c[1] > 245 && c[2] > 245)))
            .collect();
        blocks.sort_by(|a, b| {
            a.top()
                .partial_cmp(&b.top())
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    a.left()
                        .partial_cmp(&b.left())
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
        });
        out.pages.push(Page {
            width,
            height,
            blocks,
            shapes,
        });
        out.images += images.len();
        out.tables += tables.len();
    }
    Ok(out)
}

fn clean_font_name(name: &str) -> String {
    let n = name.trim();
    let n = match n.split_once('+') {
        Some((_, rest)) if rest.len() >= 3 => rest,
        _ => n,
    };
    if n.is_empty() {
        "Arial".to_string()
    } else {
        n.to_string()
    }
}

fn font_is_bold(font: &str, weight: Option<PdfFontWeight>) -> bool {
    if let Some(w) = weight {
        match w {
            PdfFontWeight::Weight600
            | PdfFontWeight::Weight700Bold
            | PdfFontWeight::Weight800
            | PdfFontWeight::Weight900 => return true,
            PdfFontWeight::Custom(v) if v >= 600 => return true,
            _ => {}
        }
    }
    let low = font.to_lowercase();
    ["bold", "black", "heavy", "semibold", "demi", "粗"].iter().any(|k| low.contains(k))
}

fn color_rgb(c: PdfColor) -> [u8; 3] {
    [c.red(), c.green(), c.blue()]
}

fn is_valid_color(c: PdfColor) -> bool {
    // PDFium 对未设置颜色的路径会返回全 0/透明；透明度为 0 视为无颜色
    c.alpha() != 0
}

fn collect_object(
    obj: PdfPageObject<'_>,
    doc: &PdfDocument,
    page_h: f32,
    images: &mut Vec<ImageItem>,
    shapes: &mut Vec<ShapeItem>,
    h_segs: &mut Vec<(f32, f32, f32)>,
    v_segs: &mut Vec<(f32, f32, f32)>,
    depth: usize,
) {
    if depth > 8 {
        return;
    }
    match obj {
        PdfPageObject::XObjectForm(form) => {
            for child in form.iter() {
                collect_object(child, doc, page_h, images, shapes, h_segs, v_segs, depth + 1);
            }
        }
        PdfPageObject::Image(im) => {
            let Ok(q) = im.bounds() else { return };
            let r = q.to_rect();
            let left = r.left().value.min(r.right().value);
            let right = r.left().value.max(r.right().value);
            let top = r.top().value.max(r.bottom().value);
            let bottom = r.top().value.min(r.bottom().value);
            let w = (right - left).max(0.0);
            let h = (top - bottom).max(0.0);
            if w < 1.0 || h < 1.0 {
                return;
            }
            let Ok(mut dyn_img) = im.get_processed_image(doc) else {
                return;
            };
            // 避免个别扫描件单张图上百 MB 的原始像素把转换内存撑爆：限制最长边 3200px
            let (iw, ih) = (dyn_img.width(), dyn_img.height());
            let max_side = 3200;
            if iw.max(ih) > max_side {
                dyn_img = dyn_img.thumbnail(max_side, max_side);
            }
            let rgba = dyn_img.to_rgba8();
            let (px_w, px_h) = (rgba.width(), rgba.height());
            if px_w < 2 || px_h < 2 {
                return;
            }
            let data = crate::viewer::encode_png_bytes(&rgba);
            images.push(ImageItem {
                data,
                x: left,
                y: (page_h - top).max(0.0),
                w,
                h,
                px_w,
                px_h,
            });
        }
        PdfPageObject::Path(path) => {
            let Ok(q) = path.bounds() else { return };
            let r = q.to_rect();
            let left = r.left().value.min(r.right().value);
            let right = r.left().value.max(r.right().value);
            let top = r.top().value.max(r.bottom().value);
            let bottom = r.top().value.min(r.bottom().value);
            let w = (right - left).max(0.0);
            let h = (top - bottom).max(0.0);
            if w < 0.3 && h < 0.3 {
                return;
            }
            let fill_mode = path.fill_mode().ok();
            let filled = matches!(fill_mode, Some(m) if m != PdfPathFillMode::None);
            let stroked = path.is_stroked().unwrap_or(false);
            let fill_color = if filled {
                path.fill_color().ok().filter(|c| is_valid_color(*c)).map(color_rgb)
            } else {
                None
            };
            let stroke_color = if stroked {
                path.stroke_color().ok().filter(|c| is_valid_color(*c)).map(color_rgb)
            } else {
                None
            };
            let x = left;
            let y = page_h - top;

            // 细长矩形/线段：表格框线
            if h <= 3.5 && w >= 5.0 {
                h_segs.push((y + h * 0.5, x, x + w));
                shapes.push(ShapeItem {
                    x,
                    y,
                    w,
                    h: h.max(0.5),
                    fill: fill_color,
                    stroke: stroke_color,
                    line: Some(true),
                });
            } else if w <= 3.5 && h >= 5.0 {
                v_segs.push((x + w * 0.5, y, y + h));
                shapes.push(ShapeItem {
                    x,
                    y,
                    w: w.max(0.5),
                    h,
                    fill: fill_color,
                    stroke: stroke_color,
                    line: Some(false),
                });
            } else {
                // 有描边的矩形框通常就是表格外框/单元格框线
                if stroked && w > 5.0 && h > 5.0 {
                    h_segs.push((y, x, x + w));
                    h_segs.push((y + h, x, x + w));
                    v_segs.push((x, y, y + h));
                    v_segs.push((x + w, y, y + h));
                }
                if w > 2.0 && h > 2.0 && (fill_color.is_some() || stroke_color.is_some()) {
                    shapes.push(ShapeItem {
                        x,
                        y,
                        w,
                        h,
                        fill: fill_color,
                        stroke: stroke_color,
                        line: None,
                    });
                }
            }
        }
        _ => {}
    }
}

fn merge_segments(mut segs: Vec<(f32, f32, f32)>) -> Vec<(f32, f32, f32)> {
    // 排序：同一条线上的先排，再按起点排
    segs.retain(|s| s.2 - s.1 >= 1.0);
    segs.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut out: Vec<(f32, f32, f32)> = Vec::new();
    for (c, a, b) in segs {
        let mut merged = false;
        for last in out.iter_mut().rev() {
            if (last.0 - c).abs() <= 2.2 {
                if a <= last.2 + 1.5 && b >= last.1 - 1.5 {
                    last.1 = last.1.min(a);
                    last.2 = last.2.max(b);
                    last.0 = (last.0 + c) * 0.5;
                    merged = true;
                    break;
                }
            } else if last.0 < c - 2.2 {
                break;
            }
        }
        if !merged {
            out.push((c, a, b));
        }
    }
    out
}

fn cluster_coords(mut vals: Vec<f32>, tol: f32) -> Vec<f32> {
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<f32> = Vec::new();
    for v in vals {
        if let Some(last) = out.last_mut() {
            if (v - *last).abs() <= tol {
                *last = (*last + v) * 0.5;
                continue;
            }
        }
        out.push(v);
    }
    out
}

fn detect_bordered_tables(
    _page_w: f32,
    _page_h: f32,
    glyphs: &[Glyph],
    h_segs: &[(f32, f32, f32)],
    v_segs: &[(f32, f32, f32)],
    consumed: &mut [bool],
) -> Vec<Table> {
    if h_segs.len() < 2 || v_segs.len() < 2 {
        return Vec::new();
    }
    let hn = h_segs.len();
    let vn = v_segs.len();
    let n = hn + vn;
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    fn union(p: &mut [usize], a: usize, b: usize) {
        let ra = find(p, a);
        let rb = find(p, b);
        if ra != rb {
            p[rb] = ra;
        }
    }
    for (hi, &(hy, ha, hb)) in h_segs.iter().enumerate() {
        for (vi, &(vx, va, vb)) in v_segs.iter().enumerate() {
            if vx >= ha - 2.5 && vx <= hb + 2.5 && hy >= va - 2.5 && hy <= vb + 2.5 {
                union(&mut parent, hi, hn + vi);
            }
        }
    }
    let mut groups: std::collections::HashMap<usize, (Vec<usize>, Vec<usize>)> =
        std::collections::HashMap::new();
    for hi in 0..hn {
        let r = find(&mut parent, hi);
        groups.entry(r).or_default().0.push(hi);
    }
    for vi in 0..vn {
        let r = find(&mut parent, hn + vi);
        groups.entry(r).or_default().1.push(vi);
    }
    let mut tables = Vec::new();
    for (_, (hs, vs)) in groups {
        if hs.len() < 2 || vs.len() < 2 {
            continue;
        }
        let xs = cluster_coords(vs.iter().map(|&i| v_segs[i].0).collect(), 2.2);
        let ys = cluster_coords(hs.iter().map(|&i| h_segs[i].0).collect(), 2.2);
        if xs.len() < 2 || ys.len() < 2 {
            continue;
        }
        let x0 = xs[0];
        let x1 = *xs.last().unwrap();
        let y0 = ys[0];
        let y1 = *ys.last().unwrap();
        let w = x1 - x0;
        let h = y1 - y0;
        if w < 18.0 || h < 8.0 {
            continue;
        }
        // 至少要有 2×1 或 1×2 的格子；单格子更大也没问题
        let rows = ys.len() - 1;
        let cols = xs.len() - 1;
        if rows == 0 || cols == 0 || rows * cols > 400 {
            continue;
        }
        // 将落在表格区域内的字符按格子归类
        let mut cell_glyphs: Vec<Vec<Glyph>> = vec![Vec::new(); rows * cols];
        for (gi, g) in glyphs.iter().enumerate() {
            let cx = (g.x0 + g.x1) * 0.5;
            let cy = (g.y0 + g.y1) * 0.5;
            if cx < x0 - 1.0 || cx > x1 + 1.0 || cy < y0 - 1.0 || cy > y1 + 1.0 {
                continue;
            }
            consumed[gi] = true;
            let col = xs
                .windows(2)
                .position(|w| cx >= w[0] - 0.5 && cx <= w[1] + 0.5)
                .unwrap_or(cols.saturating_sub(1));
            let row = ys
                .windows(2)
                .position(|w| cy >= w[0] - 0.5 && cy <= w[1] + 0.5)
                .unwrap_or(rows.saturating_sub(1));
            cell_glyphs[row * cols + col].push(g.clone());
        }
        // 合并单元格检测：根据分界线上是否存在对应线段
        let has_v_overlap = |x: f32, a: f32, b: f32| -> bool {
            v_segs.iter().any(|&(sx, sa, sb)| {
                (sx - x).abs() <= 2.5 && sb.min(b) - sa.max(a) > (b - a) * 0.45
            })
        };
        let has_h_overlap = |y: f32, a: f32, b: f32| -> bool {
            h_segs.iter().any(|&(sy, sa, sb)| {
                (sy - y).abs() <= 2.5 && sb.min(b) - sa.max(a) > (b - a) * 0.45
            })
        };
        let mut covered = vec![vec![false; cols]; rows];
        let mut cells: Vec<TableCell> = Vec::new();
        for r in 0..rows {
            for c in 0..cols {
                if covered[r][c] {
                    continue;
                }
                let mut col_span = 1usize;
                while c + col_span < cols {
                    if has_v_overlap(xs[c + col_span], ys[r], ys[r + 1]) {
                        break;
                    }
                    col_span += 1;
                }
                let mut row_span = 1usize;
                while r + row_span < rows {
                    if has_h_overlap(ys[r + row_span], xs[c], xs[c + col_span]) {
                        break;
                    }
                    // 多行合并时，中间各列也不能被竖线隔开
                    let mut split = false;
                    for k in 1..col_span {
                        if has_v_overlap(xs[c + k], ys[r + row_span], ys[r + row_span + 1]) {
                            split = true;
                            break;
                        }
                    }
                    if split {
                        break;
                    }
                    row_span += 1;
                }
                for rr in r..r + row_span {
                    for cc in c..c + col_span {
                        covered[rr][cc] = true;
                    }
                }
                let mut gs: Vec<Glyph> = Vec::new();
                for rr in r..r + row_span {
                    for cc in c..c + col_span {
                        gs.extend(cell_glyphs[rr * cols + cc].iter().cloned());
                    }
                }
                let paragraphs = cell_paragraphs(&gs);
                cells.push(TableCell {
                    row: r,
                    col: c,
                    row_span,
                    col_span,
                    paragraphs,
                });
            }
        }
        // 没有任何字符也没有清晰网格的孤立装饰框不算表格
        let text_cells = cells.iter().filter(|c| !c.plain_text().trim().is_empty()).count();
        if text_cells == 0 {
            continue;
        }
        tables.push(Table {
            x: x0,
            y: y0,
            w,
            h,
            xs,
            ys,
            cells,
        });
    }
    tables.sort_by(|a, b| {
        a.y.partial_cmp(&b.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });
    tables
}

fn cell_paragraphs(glyphs: &[Glyph]) -> Vec<Vec<TextRun>> {
    if glyphs.is_empty() {
        return Vec::new();
    }
    let raw = build_raw_lines(glyphs.to_vec());
    raw.into_iter()
        .map(|line| line_runs(&line.glyphs, 1e9))
        .filter(|r| !runs_text(r).trim().is_empty())
        .collect()
}

struct RawLine {
    glyphs: Vec<Glyph>,
}

fn build_raw_lines(mut glyphs: Vec<Glyph>) -> Vec<RawLine> {
    if glyphs.is_empty() {
        return Vec::new();
    }
    glyphs.sort_by(|a, b| {
        let ay = (a.y0 + a.y1) * 0.5;
        let by = (b.y0 + b.y1) * 0.5;
        ay.partial_cmp(&by)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut lines: Vec<RawLine> = Vec::new();
    let mut line_cy: Vec<f32> = Vec::new();
    let mut line_h: Vec<f32> = Vec::new();
    for g in glyphs {
        let cy = (g.y0 + g.y1) * 0.5;
        let h = (g.y1 - g.y0).max(g.size * 0.6);
        let mut placed = false;
        if !lines.is_empty() {
            let idx = lines.len() - 1;
            let tol = 0.55 * line_h[idx].max(h).min(g.size * 1.2).max(2.5);
            if (cy - line_cy[idx]).abs() <= tol {
                lines[idx].glyphs.push(g.clone());
                let n = lines[idx].glyphs.len() as f32;
                line_cy[idx] = (line_cy[idx] * (n - 1.0) + cy) / n;
                line_h[idx] = line_h[idx].max(h);
                placed = true;
            }
        }
        if !placed {
            lines.push(RawLine { glyphs: vec![g] });
            line_cy.push(cy);
            line_h.push(h);
        }
    }
    for l in lines.iter_mut() {
        l.glyphs
            .sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
    }
    lines
}

fn build_lines(glyphs: &[Glyph], _page_w: f32) -> Vec<TextLine> {
    let raw = build_raw_lines(glyphs.to_vec());
    let mut out = Vec::new();
    for rl in raw {
        let cells = split_cells(&rl.glyphs);
        if cells.is_empty() {
            continue;
        }
        let x0 = rl
            .glyphs
            .iter()
            .map(|g| g.x0)
            .fold(f32::INFINITY, f32::min);
        let y0 = rl
            .glyphs
            .iter()
            .map(|g| g.y0)
            .fold(f32::INFINITY, f32::min);
        let x1 = rl
            .glyphs
            .iter()
            .map(|g| g.x1)
            .fold(f32::NEG_INFINITY, f32::max);
        let y1 = rl
            .glyphs
            .iter()
            .map(|g| g.y1)
            .fold(f32::NEG_INFINITY, f32::max);
        let mut runs: Vec<TextRun> = Vec::new();
        for (ci, cell) in cells.iter().enumerate() {
            if ci > 0 {
                // 单元格之间保留一个空格，便于 Word/PPT 中整行复制阅读
                let need_space = runs
                    .last()
                    .and_then(|r| r.text.chars().last())
                    .map(|c| !c.is_whitespace())
                    .unwrap_or(false)
                    && cells[ci - 1]
                        .runs
                        .last()
                        .and_then(|r| r.text.chars().last())
                        .map(|c| !c.is_whitespace())
                        .unwrap_or(false);
                if need_space {
                    if let Some(last) = runs.last_mut() {
                        last.text.push(' ');
                    }
                }
            }
            runs.extend(cell.runs.iter().cloned());
        }
        out.push(TextLine {
            x0,
            y0,
            x1,
            y1,
            runs,
            cells,
        });
    }
    out
}

fn split_cells(glyphs: &[Glyph]) -> Vec<LineCell> {
    if glyphs.is_empty() {
        return Vec::new();
    }
    let mut groups: Vec<Vec<Glyph>> = vec![vec![glyphs[0].clone()]];
    let mut order = glyphs.to_vec();
    order.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
    groups.clear();
    let mut cur: Vec<Glyph> = vec![order[0].clone()];
    for g in order.into_iter().skip(1) {
        let prev = cur.last().unwrap();
        let gap = g.x0 - prev.x1;
        let threshold = (g.size.max(prev.size) * 1.9).max(14.0);
        if gap > threshold {
            groups.push(std::mem::take(&mut cur));
        }
        cur.push(g);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    groups
        .into_iter()
        .map(|gs| {
            let x0 = gs.iter().map(|g| g.x0).fold(f32::INFINITY, f32::min);
            let y0 = gs.iter().map(|g| g.y0).fold(f32::INFINITY, f32::min);
            let x1 = gs.iter().map(|g| g.x1).fold(f32::NEG_INFINITY, f32::max);
            let y1 = gs.iter().map(|g| g.y1).fold(f32::NEG_INFINITY, f32::max);
            let runs = line_runs(&gs, 1e9);
            LineCell {
                x0,
                y0,
                x1,
                y1,
                runs,
            }
        })
        .collect()
}

/// 把一排字符拼成带样式的 run；`cell_gap_break` 传很大值表示不按空隙切段
fn line_runs(glyphs: &[Glyph], _cell_gap_break: f32) -> Vec<TextRun> {
    let mut out: Vec<TextRun> = Vec::new();
    if glyphs.is_empty() {
        return out;
    }
    let mut prev: Option<&Glyph> = None;
    for g in glyphs {
        if let Some(p) = prev {
            let gap = g.x0 - p.x1;
            let both_cjk = is_cjk(p.ch) && is_cjk(g.ch);
            let need_space = if both_cjk {
                gap > g.size.max(p.size) * 0.78
            } else {
                gap > g.size.max(p.size) * 0.28
            } && !p.ch.is_whitespace()
                && !g.ch.is_whitespace();
            if need_space {
                if let Some(last) = out.last_mut() {
                    if !last.text.ends_with(' ') {
                        last.text.push(' ');
                    }
                }
            }
        }
        let ch = if g.ch == '\t' { ' ' } else { g.ch };
        if ch.is_control() {
            prev = Some(g);
            continue;
        }
        let size = (g.size * 10.0).round() / 10.0;
        let same_style = out
            .last()
            .map(|r| {
                (r.size - size).abs() < 0.35
                    && r.bold == g.bold
                    && r.italic == g.italic
                    && r.color == g.color
                    && r.font.eq_ignore_ascii_case(&g.font)
            })
            .unwrap_or(false);
        if same_style {
            out.last_mut().unwrap().text.push(ch);
        } else {
            out.push(TextRun {
                text: ch.to_string(),
                font: g.font.clone(),
                size,
                bold: g.bold,
                italic: g.italic,
                color: g.color,
            });
        }
        prev = Some(g);
    }
    // 清理空 run
    out.retain(|r| !r.text.is_empty());
    out
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

/// 无边框表格启发式：连续 3 行以上、每行被较大空隙分成 >=2 列、每格内容较短。
fn detect_borderless_tables(
    lines: &[TextLine],
    _page_w: f32,
    _page_h: f32,
) -> (Vec<Table>, Vec<bool>) {
    let mut tables = Vec::new();
    let mut keep = vec![true; lines.len()];
    let mut i = 0usize;
    while i < lines.len() {
        let ok_line = |l: &TextLine| -> bool {
            if l.cells.len() < 2 {
                return false;
            }
            // 每格太长通常是双栏正文，不应当作表格
            l.cells.iter().all(|c| runs_text(&c.runs).trim().chars().count() <= 26)
                && l.cells.len() <= 12
        };
        if !ok_line(&lines[i]) {
            i += 1;
            continue;
        }
        let ncols = lines[i].cells.len();
        let mut j = i + 1;
        while j < lines.len() {
            if !ok_line(&lines[j]) || lines[j].cells.len() != ncols {
                break;
            }
            let gap_y = lines[j].y0 - lines[j - 1].y1;
            let max_size = lines[j].max_size().max(lines[j - 1].max_size());
            if gap_y > (max_size * 2.2).max(30.0) {
                break;
            }
            j += 1;
        }
        let row_count = j - i;
        if row_count >= 3 {
            // 检查列起点是否大致对齐
            let mut aligned = true;
            for c in 1..ncols {
                let mut xs: Vec<f32> = (i..j).map(|r| lines[r].cells[c].x0).collect();
                xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let med = xs[xs.len() / 2];
                if xs.iter().any(|x| (x - med).abs() > 16.0) {
                    aligned = false;
                    break;
                }
            }
            if aligned {
                let mut xs: Vec<f32> = Vec::new();
                let first_left = lines[i..j]
                    .iter()
                    .map(|l| l.cells[0].x0)
                    .fold(f32::INFINITY, f32::min);
                xs.push(first_left);
                for c in 0..ncols - 1 {
                    let left_end = lines[i..j]
                        .iter()
                        .map(|l| l.cells[c].x1)
                        .fold(f32::NEG_INFINITY, f32::max);
                    let right_start = lines[i..j]
                        .iter()
                        .map(|l| l.cells[c + 1].x0)
                        .fold(f32::INFINITY, f32::min);
                    xs.push((left_end + right_start) * 0.5);
                }
                let last_right = lines[i..j]
                    .iter()
                    .map(|l| l.cells[ncols - 1].x1)
                    .fold(f32::NEG_INFINITY, f32::max);
                xs.push(last_right);
                let mut ys: Vec<f32> = vec![lines[i].y0];
                for r in i..j - 1 {
                    ys.push((lines[r].y1 + lines[r + 1].y0) * 0.5);
                }
                ys.push(lines[j - 1].y1);
                xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                // 去掉因列重叠产生的非递增边界
                let mut clean_xs = vec![xs[0]];
                for &x in xs.iter().skip(1) {
                    if x > *clean_xs.last().unwrap() + 2.0 {
                        clean_xs.push(x);
                    }
                }
                if clean_xs.len() == ncols + 1 {
                    ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let mut clean_ys = vec![ys[0]];
                    for &y in ys.iter().skip(1) {
                        if y > *clean_ys.last().unwrap() + 1.0 {
                            clean_ys.push(y);
                        }
                    }
                    if clean_ys.len() == row_count + 1 {
                        let mut cells = Vec::new();
                        for r in 0..row_count {
                            for c in 0..ncols {
                                let runs = lines[i + r].cells[c].runs.clone();
                                let paras = if runs_text(&runs).trim().is_empty() {
                                    Vec::new()
                                } else {
                                    vec![runs]
                                };
                                cells.push(TableCell {
                                    row: r,
                                    col: c,
                                    row_span: 1,
                                    col_span: 1,
                                    paragraphs: paras,
                                });
                            }
                        }
                        let x = clean_xs[0];
                        let y = clean_ys[0];
                        let w = *clean_xs.last().unwrap() - x;
                        let h = *clean_ys.last().unwrap() - y;
                        tables.push(Table {
                            x,
                            y,
                            w,
                            h,
                            xs: clean_xs,
                            ys: clean_ys,
                            cells,
                        });
                        for k in i..j {
                            keep[k] = false;
                        }
                        i = j;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    (tables, keep)
}