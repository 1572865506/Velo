//! PDF → XLSX：表格输出为原生单元格（含边框/合并/换行），普通文字按行与栏位写入
//! 可编辑单元格，图片作为独立图片对象锚定在工作表中，不会把整页压成图片。

use super::extract::{runs_text, Block, Table};
use super::xml_escape;
use super::zip::ZipBuilder;
use super::ExtractedDoc;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

const EMU_PER_PT: f32 = 12700.0;

#[derive(Clone, PartialEq)]
struct StyleKey {
    bold: bool,
    italic: bool,
    size: f32, // pt
    color: [u8; 3],
    border: bool,
    header: bool,
    align: u8, // 0 left, 1 center, 2 right
}

impl Default for StyleKey {
    fn default() -> Self {
        Self {
            bold: false,
            italic: false,
            size: 10.0,
            color: [32, 32, 32],
            border: false,
            header: false,
            align: 0,
        }
    }
}

struct StyleRegistry {
    keys: Vec<StyleKey>,
}

impl StyleRegistry {
    fn new() -> Self {
        Self {
            keys: vec![StyleKey::default()],
        }
    }
    fn intern(&mut self, key: StyleKey) -> usize {
        if let Some(i) = self.keys.iter().position(|k| k == &key) {
            return i;
        }
        self.keys.push(key);
        self.keys.len() - 1
    }
}

struct CellOut {
    row: u32,
    col: u32,
    text: String,
    style: usize,
}

struct ImageOut {
    row: u32,
    col: u32,
    name: String,
    data: Vec<u8>,
    cx: i64,
    cy: i64,
}

struct Sheet {
    name: String,
    cells: Vec<CellOut>,
    merges: Vec<(u32, u32, u32, u32)>, // row, col, row_span, col_span
    col_widths: HashMap<u32, f32>,
    row_heights: HashMap<u32, f32>,
    images: Vec<ImageOut>,
    max_row: u32,
    max_col: u32,
}

impl Sheet {
    fn new(name: String) -> Self {
        Self {
            name,
            cells: Vec::new(),
            merges: Vec::new(),
            col_widths: HashMap::new(),
            row_heights: HashMap::new(),
            images: Vec::new(),
            max_row: 0,
            max_col: 0,
        }
    }
    fn put(&mut self, row: u32, col: u32, text: String, style: usize) {
        if text.is_empty() {
            return;
        }
        self.max_row = self.max_row.max(row);
        self.max_col = self.max_col.max(col);
        // 同一坐标若已有内容，追加（避免覆盖）
        if let Some(c) = self.cells.iter_mut().find(|c| c.row == row && c.col == col) {
            if !c.text.ends_with('\n') {
                c.text.push('\n');
            }
            c.text.push_str(&text);
            return;
        }
        self.cells.push(CellOut {
            row,
            col,
            text,
            style,
        });
    }
    fn widen(&mut self, col: u32, w: f32) {
        let cur = self.col_widths.get(&col).copied().unwrap_or(8.43);
        if w > cur {
            self.col_widths.insert(col, w.min(110.0));
        }
    }
    fn set_height(&mut self, row: u32, h: f32) {
        let cur = self.row_heights.get(&row).copied().unwrap_or(15.0);
        if h > cur {
            self.row_heights.insert(row, h.min(409.0));
        }
    }
}

pub fn build_xlsx(doc: &ExtractedDoc, title: &str) -> Vec<u8> {
    let mut styles = StyleRegistry::new();
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut next_image = 1u32;
    for (pi, page) in doc.pages.iter().enumerate() {
        let mut sh = Sheet::new(format!("Page {}", pi + 1));
        // 非表格文本的列起点聚类（按 x 坐标），让分栏文本落到对应列
        let mut col_x: Vec<f32> = Vec::new();
        for b in &page.blocks {
            if let Block::Text(l) = b {
                if l.cells.len() > 1 {
                    for c in &l.cells {
                        if !col_x.iter().any(|x| (x - c.x0).abs() <= 10.0) {
                            col_x.push(c.x0);
                        }
                    }
                }
            }
        }
        col_x.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut cursor_row = 0u32;

        for block in &page.blocks {
            match block {
                Block::Table(t) => {
                    if cursor_row > 0 {
                        cursor_row += 1;
                    }
                    write_table(&mut sh, t, cursor_row, 0, &mut styles);
                    cursor_row += t.rows() as u32 + 1;
                }
                Block::Text(l) => {
                    let row = cursor_row;
                    let size = l.max_size();
                    if l.cells.len() <= 1 || col_x.is_empty() {
                        let text = l.text();
                        let chars = text.chars().count() as f32;
                        let key = StyleKey {
                            bold: l.runs.iter().any(|r| r.bold) || size >= 15.0,
                            italic: l.runs.iter().any(|r| r.italic),
                            size,
                            color: l.runs.first().map(|r| r.color).unwrap_or([32, 32, 32]),
                            border: false,
                            header: false,
                            align: if (l.x0 + l.x1) * 0.5 > page.width * 0.52
                                && l.x0 > page.width * 0.55
                            {
                                2
                            } else {
                                0
                            },
                        };
                        let sid = styles.intern(key);
                        sh.put(row, 0, text, sid);
                        sh.widen(0, (chars * 1.05 + 4.0).clamp(10.0, 110.0));
                    } else {
                        for c in &l.cells {
                            let mut best = 0usize;
                            let mut best_d = f32::INFINITY;
                            for (i, x) in col_x.iter().enumerate() {
                                let d = (c.x0 - *x).abs();
                                if d < best_d {
                                    best_d = d;
                                    best = i;
                                }
                            }
                            let text = runs_text(&c.runs);
                            if text.trim().is_empty() {
                                continue;
                            }
                            let key = StyleKey {
                                bold: c.runs.iter().any(|r| r.bold) || size >= 15.0,
                                italic: c.runs.iter().any(|r| r.italic),
                                size,
                                color: c.runs.first().map(|r| r.color).unwrap_or([32, 32, 32]),
                                border: false,
                                header: false,
                                align: 0,
                            };
                            let sid = styles.intern(key);
                            let chars = text.chars().count() as f32;
                            sh.put(row, best as u32, text, sid);
                            sh.widen(best as u32, (chars * 1.05 + 4.0).clamp(10.0, 110.0));
                        }
                    }
                    sh.set_height(row, (size * 1.5).max(15.0));
                    cursor_row += 1;
                }
                Block::Image(im) => {
                    if cursor_row > 0 {
                        cursor_row += 1;
                    }
                    let max_w = (page.width * 0.78).max(120.0);
                    let (w, h) = if im.w > max_w {
                        (max_w, im.h * max_w / im.w.max(1.0))
                    } else {
                        (im.w.max(8.0), im.h.max(8.0))
                    };
                    let name = format!("image{}.png", next_image);
                    next_image += 1;
                    sh.images.push(ImageOut {
                        row: cursor_row,
                        col: 0,
                        name,
                        data: im.data.clone(),
                        cx: (w * EMU_PER_PT).round() as i64,
                        cy: (h * EMU_PER_PT).round() as i64,
                    });
                    let est_rows = ((h / 15.0).ceil() as u32).max(2) + 1;
                    cursor_row += est_rows;
                }
            }
        }
        sheets.push(sh);
    }
    if sheets.is_empty() {
        sheets.push(Sheet::new("Page 1".into()));
    }

    let mut zip = ZipBuilder::new();
    let sheet_count = sheets.len();

    // [Content_Types].xml
    let mut ct = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
        "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
        "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
        "<Default Extension=\"png\" ContentType=\"image/png\"/>",
        "<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>",
        "<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>",
        "<Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>",
        "<Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>"
    ));
    for i in 1..=sheet_count {
        let _ = write!(ct, "<Override PartName=\"/xl/worksheets/sheet{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>");
    }
    let mut drawing_idx = 0usize;
    let mut sheet_drawing: Vec<Option<usize>> = vec![None; sheet_count];
    for (i, sh) in sheets.iter().enumerate() {
        if !sh.images.is_empty() {
            drawing_idx += 1;
            sheet_drawing[i] = Some(drawing_idx);
            let _ = write!(ct, "<Override PartName=\"/xl/drawings/drawing{drawing_idx}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.drawing+xml\"/>");
        }
    }
    ct.push_str("</Types>");
    zip.add_deflate("[Content_Types].xml", ct.as_bytes());

    let root_rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>",
        "<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/>",
        "<Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties\" Target=\"docProps/app.xml\"/>",
        "</Relationships>"
    );
    zip.add_deflate("_rels/.rels", root_rels.as_bytes());

    let core_xml = format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
            "<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" ",
            "xmlns:dc=\"http://purl.org/dc/elements/1.1/\">",
            "<dc:title>{}</dc:title><dc:creator>Velo</dc:creator><cp:lastModifiedBy>Velo</cp:lastModifiedBy>",
            "</cp:coreProperties>"
        ),
        xml_escape(title)
    );
    zip.add_deflate("docProps/core.xml", core_xml.as_bytes());
    let app_xml = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\">",
        "<Application>Velo</Application></Properties>"
    );
    zip.add_deflate("docProps/app.xml", app_xml.as_bytes());

    // workbook.xml
    let mut workbook = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" ",
        "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
        "<sheets>"
    ));
    for (i, sh) in sheets.iter().enumerate() {
        let _ = write!(
            workbook,
            "<sheet name=\"{}\" sheetId=\"{}\" r:id=\"rId{}\"/>",
            xml_escape(&sh.name),
            i + 1,
            i + 1
        );
    }
    workbook.push_str("</sheets><calcPr calcId=\"160000\"/></workbook>");
    zip.add_deflate("xl/workbook.xml", workbook.as_bytes());

    let mut wb_rels = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">"
    ));
    for i in 1..=sheet_count {
        let _ = write!(
            wb_rels,
            "<Relationship Id=\"rId{i}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{i}.xml\"/>"
        );
    }
    let _ = write!(
        wb_rels,
        "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>",
        sheet_count + 1
    );
    wb_rels.push_str("</Relationships>");
    zip.add_deflate("xl/_rels/workbook.xml.rels", wb_rels.as_bytes());

    let styles_xml = build_styles_xml(&styles.keys);
    zip.add_deflate("xl/styles.xml", styles_xml.as_bytes());

    for (si, sh) in sheets.iter().enumerate() {
        let sheet_xml = build_sheet_xml(sh);
        zip.add_deflate(&format!("xl/worksheets/sheet{}.xml", si + 1), sheet_xml.as_bytes());
        if let Some(dn) = sheet_drawing[si] {
            let rels = format!(
                concat!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
                    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
                    "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing\" Target=\"../drawings/drawing{dn}.xml\"/>",
                    "</Relationships>"
                ),
                dn = dn
            );
            zip.add_deflate(
                &format!("xl/worksheets/_rels/sheet{}.xml.rels", si + 1),
                rels.as_bytes(),
            );
        }
    }

    // Drawings: 每个带图工作表一个 drawing xml + rels
    let mut media_counter = 1usize;
    let mut drawing_no = 0usize;
    for sh in &sheets {
        if sh.images.is_empty() {
            continue;
        }
        drawing_no += 1;
        let mut drawing = String::from(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
            "<xdr:wsDr xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\" ",
            "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
            "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">"
        ));
        let mut drels = String::from(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">"
        ));
        for (k, im) in sh.images.iter().enumerate() {
            let rid = format!("rId{}", k + 1);
            let media_name = format!("image{}.png", media_counter);
            media_counter += 1;
            zip.add_store(&format!("xl/media/{}", media_name), &im.data);
            let _ = write!(
                drels,
                "<Relationship Id=\"{rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/{media_name}\"/>"
            );
            let _ = write!(
                drawing,
                concat!(
                    "<xdr:oneCellAnchor><xdr:from><xdr:col>{col}</xdr:col><xdr:colOff>0</xdr:colOff>",
                    "<xdr:row>{row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from>",
                    "<xdr:ext cx=\"{cx}\" cy=\"{cy}\"/>",
                    "<xdr:pic><xdr:nvPicPr><xdr:cNvPr id=\"{id}\" name=\"Picture {id}\"/>",
                    "<xdr:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></xdr:cNvPicPr></xdr:nvPicPr>",
                    "<xdr:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill>",
                    "<xdr:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>",
                    "<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic>",
                    "<xdr:clientData/></xdr:oneCellAnchor>"
                ),
                col = im.col,
                row = im.row,
                cx = im.cx,
                cy = im.cy,
                id = k + 1,
                rid = rid,
            );
        }
        drawing.push_str("</xdr:wsDr>");
        drels.push_str("</Relationships>");
        zip.add_deflate(
            &format!("xl/drawings/drawing{}.xml", drawing_no),
            drawing.as_bytes(),
        );
        zip.add_deflate(
            &format!("xl/drawings/_rels/drawing{}.xml.rels", drawing_no),
            drels.as_bytes(),
        );
    }
    zip.finish()
}

fn write_table(sh: &mut Sheet, t: &Table, base_row: u32, base_col: u32, styles: &mut StyleRegistry) {
    let cols = t.cols();
    let rows = t.rows();
    for c in 0..cols {
        let w_pt = t.xs.get(c + 1).copied().unwrap_or(0.0) - t.xs.get(c).copied().unwrap_or(0.0);
        let mut max_chars = 0usize;
        for cell in &t.cells {
            if cell.col == c {
                for line in cell.plain_text().lines() {
                    max_chars = max_chars.max(line.chars().count());
                }
            }
        }
        let w = (w_pt / 6.8).max(max_chars as f32 * 1.05 + 3.0).clamp(8.0, 100.0);
        sh.widen(base_col + c as u32, w);
    }
    let mut row_heights: Vec<f32> = vec![18.0; rows];
    for cell in &t.cells {
        let r = base_row + cell.row as u32;
        let c = base_col + cell.col as u32;
        let text = cell.plain_text();
        if cell.row_span > 1 || cell.col_span > 1 {
            sh.merges.push((
                r,
                c,
                cell.row_span as u32,
                cell.col_span as u32,
            ));
        }
        let max_sz = cell
            .paragraphs
            .iter()
            .flat_map(|p| p.iter())
            .map(|r| r.size)
            .fold(10.0_f32, f32::max);
        let bold = cell.row == 0 || cell.paragraphs.iter().flat_map(|p| p.iter()).any(|r| r.bold);
        let italic = cell.paragraphs.iter().flat_map(|p| p.iter()).any(|r| r.italic);
        let color = cell
            .paragraphs
            .iter()
            .flat_map(|p| p.iter())
            .next()
            .map(|r| r.color)
            .unwrap_or([32, 32, 32]);
        let numeric = !text.is_empty()
            && text
                .trim()
                .chars()
                .all(|ch| ch.is_ascii_digit() || "+-.,%()￥$€£ ".contains(ch));
        let key = StyleKey {
            bold,
            italic,
            size: max_sz.clamp(8.0, 28.0),
            color,
            border: true,
            header: cell.row == 0,
            align: if cell.row == 0 || cell.col_span > 1 {
                1
            } else if numeric {
                2
            } else {
                0
            },
        };
        let sid = styles.intern(key);
        if !text.is_empty() {
            sh.put(r, c, text.clone(), sid);
        }
        let lines = text.lines().count().max(1) as f32;
        let h = (max_sz * 1.35 * lines + 4.0).max(16.0);
        row_heights[cell.row] = row_heights[cell.row].max(h);
    }
    for (r, h) in row_heights.into_iter().enumerate() {
        sh.set_height(base_row + r as u32, h);
    }
}

fn col_letter(mut col: u32) -> String {
    let mut s = Vec::new();
    col += 1;
    while col > 0 {
        let rem = ((col - 1) % 26) as u8;
        s.push((b'A' + rem) as char);
        col = (col - 1) / 26;
    }
    s.iter().rev().collect()
}

fn build_sheet_xml(sh: &Sheet) -> String {
    let mut rows: BTreeMap<u32, Vec<&CellOut>> = BTreeMap::new();
    for c in &sh.cells {
        rows.entry(c.row).or_default().push(c);
    }
    let mut xml = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" ",
        "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
        "<sheetViews><sheetView workbookViewId=\"0\"/></sheetViews>",
        "<sheetFormatPr defaultRowHeight=\"15\"/>"
    ));
    if !sh.col_widths.is_empty() {
        xml.push_str("<cols>");
        let mut ws: Vec<(u32, f32)> = sh.col_widths.iter().map(|(k, v)| (*k, *v)).collect();
        ws.sort_by_key(|(k, _)| *k);
        for (c, w) in ws {
            let _ = write!(
                xml,
                "<col min=\"{n}\" max=\"{n}\" width=\"{w:.1}\" customWidth=\"1\"/>",
                n = c + 1,
                w = w
            );
        }
        xml.push_str("</cols>");
    }
    xml.push_str("<sheetData>");
    for (r, cells) in rows {
        let _ = write!(xml, "<row r=\"{}\"", r + 1);
        if let Some(h) = sh.row_heights.get(&r) {
            let _ = write!(xml, " ht=\"{:.1}\" customHeight=\"1\"", h);
        }
        xml.push('>');
        let mut sorted: Vec<&CellOut> = cells;
        sorted.sort_by_key(|c| c.col);
        for cell in sorted {
            let _ = write!(
                xml,
                "<c r=\"{}{}\" s=\"{}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                col_letter(cell.col),
                cell.row + 1,
                cell.style,
                xml_escape(&cell.text).replace('\n', "&#10;")
            );
        }
        xml.push_str("</row>");
    }
    xml.push_str("</sheetData>");
    if !sh.merges.is_empty() {
        let _ = write!(xml, "<mergeCells count=\"{}\">", sh.merges.len());
        for (r, c, rs, cs) in &sh.merges {
            let r1 = r + 1;
            let r2 = r + rs;
            let c1 = col_letter(*c);
            let c2 = col_letter(c + cs - 1);
            let _ = write!(xml, "<mergeCell ref=\"{c1}{r1}:{c2}{r2}\"/>");
        }
        xml.push_str("</mergeCells>");
    }
    if !sh.images.is_empty() {
        xml.push_str("<drawing r:id=\"rId1\"/>");
    }
    xml.push_str("</worksheet>");
    xml
}

fn build_styles_xml(keys: &[StyleKey]) -> String {
    let mut xml = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">",
        "<fonts count=\""
    ));
    let _ = write!(xml, "{}\">", keys.len());
    for k in keys {
        let _ = write!(
            xml,
            "<font><sz val=\"{}\"/><color rgb=\"FF{r:02X}{g:02X}{b:02X}\"/><name val=\"{name}\"/>",
            k.size,
            r = k.color[0],
            g = k.color[1],
            b = k.color[2],
            name = xml_escape("Arial")
        );
        if k.bold {
            xml.push_str("<b/>");
        }
        if k.italic {
            xml.push_str("<i/>");
        }
        xml.push_str("</font>");
    }
    xml.push_str(concat!(
        "</fonts><fills count=\"3\">",
        "<fill><patternFill patternType=\"none\"/></fill>",
        "<fill><patternFill patternType=\"gray125\"/></fill>",
        "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFDCE6F1\"/><bgColor indexed=\"64\"/></patternFill></fill>",
        "</fills><borders count=\"2\">",
        "<border><left/><right/><top/><bottom/><diagonal/></border>",
        "<border><left style=\"thin\"><color rgb=\"FF9AA3AD\"/></left><right style=\"thin\"><color rgb=\"FF9AA3AD\"/></right><top style=\"thin\"><color rgb=\"FF9AA3AD\"/></top><bottom style=\"thin\"><color rgb=\"FF9AA3AD\"/></bottom><diagonal/></border>",
        "</borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>"
    ));
    let _ = write!(xml, "<cellXfs count=\"{}\">", keys.len());
    for (i, k) in keys.iter().enumerate() {
        let border = if k.border { 1 } else { 0 };
        let fill = if k.header { 2 } else { 0 };
        let align = ["left", "center", "right"][k.align.min(2) as usize];
        let _ = write!(
            xml,
            "<xf numFmtId=\"0\" fontId=\"{i}\" fillId=\"{fill}\" borderId=\"{border}\" xfId=\"0\" applyFont=\"1\" applyFill=\"1\" applyBorder=\"1\" applyAlignment=\"1\"><alignment horizontal=\"{align}\" vertical=\"center\" wrapText=\"1\"/></xf>"
        );
    }
    xml.push_str("</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>");
    xml
}