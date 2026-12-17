//! PDF → DOCX（高保真可编辑版）
//! 文字按原字体/字号/颜色/粗斜体还原为 Word 文本 run；表格输出为真正的 w:tbl 表格
//! （含合并单元格）；图片单独嵌入为图片对象，不把整页压成截图。

use super::extract::{runs_text, Block, ImageItem, Table, TextLine, TextRun};
use super::xml_escape;
use super::zip::ZipBuilder;
use super::ExtractedDoc;
use std::fmt::Write as _;

const TWIPS_PER_PT: f32 = 20.0;
const EMU_PER_PT: f32 = 12700.0;
const MARGIN_PT: f32 = 36.0;

struct Media {
    rel_id: String,
    name: String,
    data: Vec<u8>,
}

pub fn build_docx(doc: &ExtractedDoc, title: &str) -> Vec<u8> {
    let mut media: Vec<Media> = Vec::new();
    let mut body = String::new();
    let mut next_doc_pr = 1u32;
    let mut next_media = 1u32;
    let page_count = doc.pages.len();
    for (pi, page) in doc.pages.iter().enumerate() {
        let content_w = (page.width - MARGIN_PT * 2.0).max(120.0);
        let mut idx = 0usize;
        while idx < page.blocks.len() {
            match &page.blocks[idx] {
                Block::Table(t) => {
                    write_table(&mut body, t);
                    idx += 1;
                    body.push_str("<w:p><w:pPr><w:spacing w:after=\"60\"/></w:pPr></w:p>");
                }
                Block::Image(im) => {
                    let (w_pt, h_pt) = fit_image(im, content_w);
                    let rid = format!("rId{}", media.len() + 2);
                    let name = format!("media/image{}.png", next_media);
                    next_media += 1;
                    media.push(Media {
                        rel_id: rid.clone(),
                        name: name.clone(),
                        data: im.data.clone(),
                    });
                    write_image_para(
                        &mut body,
                        &rid,
                        next_doc_pr,
                        im,
                        w_pt,
                        h_pt,
                        page.width,
                        content_w,
                    );
                    next_doc_pr += 1;
                    idx += 1;
                }
                Block::Text(_) => {
                    let start = idx;
                    let mut end = start + 1;
                    while end < page.blocks.len() {
                        if let (Block::Text(prev), Block::Text(next)) =
                            (&page.blocks[end - 1], &page.blocks[end])
                        {
                            if can_merge_paragraph(prev, next) {
                                end += 1;
                                continue;
                            }
                        }
                        break;
                    }
                    let lines: Vec<&TextLine> = page.blocks[start..end]
                        .iter()
                        .filter_map(|b| match b {
                            Block::Text(l) => Some(l),
                            _ => None,
                        })
                        .collect();
                    if !lines.is_empty() {
                        let gap_after = next_gap(&page.blocks, end);
                        write_paragraph(&mut body, &lines, page.width, content_w, gap_after);
                    }
                    idx = end;
                }
            }
        }
        if pi + 1 < page_count {
            body.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>");
        }
    }
    let (pw, ph) = doc
        .pages
        .first()
        .map(|p| (p.width, p.height))
        .unwrap_or((595.0, 842.0));
    let pw_tw = (pw * TWIPS_PER_PT).round() as i32;
    let ph_tw = (ph * TWIPS_PER_PT).round() as i32;
    let m = (MARGIN_PT * TWIPS_PER_PT).round() as i32;

    let document_xml = format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
            "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" ",
            "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" ",
            "xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" ",
            "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
            "xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">",
            "<w:body>{body}<w:sectPr><w:pgSz w:w=\"{pw_tw}\" w:h=\"{ph_tw}\"/>",
            "<w:pgMar w:top=\"{m}\" w:right=\"{m}\" w:bottom=\"{m}\" w:left=\"{m}\" ",
            "w:header=\"360\" w:footer=\"360\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>"
        ),
        body = body,
        pw_tw = pw_tw,
        ph_tw = ph_tw,
        m = m,
    );

    let mut rels = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>"
    ));
    for m in &media {
        let _ = write!(
            rels,
            "<Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"{}\"/>",
            xml_escape(&m.rel_id),
            xml_escape(&m.name)
        );
    }
    rels.push_str("</Relationships>");

    let content_types = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
        "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
        "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
        "<Default Extension=\"png\" ContentType=\"image/png\"/>",
        "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>",
        "<Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>",
        "<Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>",
        "<Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>",
        "</Types>"
    );
    let root_rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>",
        "<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/>",
        "<Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties\" Target=\"docProps/app.xml\"/>",
        "</Relationships>"
    );
    let styles_xml = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">",
        "<w:docDefaults><w:rPrDefault><w:rPr>",
        "<w:rFonts w:ascii=\"Arial\" w:hAnsi=\"Arial\" w:eastAsia=\"微软雅黑\" w:cs=\"Arial\"/>",
        "<w:sz w:val=\"21\"/><w:szCs w:val=\"21\"/><w:lang w:val=\"en-US\" w:eastAsia=\"zh-CN\"/>",
        "</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr>",
        "<w:spacing w:after=\"80\" w:line=\"276\" w:lineRule=\"auto\"/>",
        "</w:pPr></w:pPrDefault></w:docDefaults>",
        "<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style>",
        "<w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/></w:style>",
        "</w:styles>"
    );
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
    let app_xml = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\">",
        "<Application>Velo</Application></Properties>"
    );

    let mut zip = ZipBuilder::new();
    zip.add_deflate("[Content_Types].xml", content_types.as_bytes());
    zip.add_deflate("_rels/.rels", root_rels.as_bytes());
    zip.add_deflate("word/document.xml", document_xml.as_bytes());
    zip.add_deflate("word/styles.xml", styles_xml.as_bytes());
    zip.add_deflate("word/_rels/document.xml.rels", rels.as_bytes());
    zip.add_deflate("docProps/core.xml", core_xml.as_bytes());
    zip.add_deflate("docProps/app.xml", app_xml.as_bytes());
    for m in &media {
        zip.add_store(&format!("word/{}", m.name), &m.data);
    }
    zip.finish()
}

fn can_merge_paragraph(a: &TextLine, b: &TextLine) -> bool {
    if a.runs.is_empty() || b.runs.is_empty() {
        return false;
    }
    let gap = b.y0 - a.y1;
    let size_a = a.max_size();
    let size_b = b.max_size();
    if gap > size_a.max(size_b) * 1.05 || gap < -2.0 {
        return false;
    }
    if (size_a - size_b).abs() > 1.2 {
        return false;
    }
    if (a.x0 - b.x0).abs() > (size_a * 0.9).max(6.0) {
        return false;
    }
    let fa = a.runs[0].font.to_lowercase();
    let fb = b.runs[0].font.to_lowercase();
    if a.runs[0].bold != b.runs[0].bold && (size_a - size_b).abs() > 0.3 {
        return false;
    }
    fa == fb || (a.runs[0].size - b.runs[0].size).abs() < 0.3
}

fn next_gap(blocks: &[Block], idx: usize) -> f32 {
    if idx >= blocks.len() || idx == 0 {
        return 0.0;
    }
    let prev_bottom = match &blocks[idx - 1] {
        Block::Text(l) => l.y1,
        Block::Image(im) => im.y + im.h,
        Block::Table(t) => t.y + t.h,
    };
    (blocks[idx].top() - prev_bottom).max(0.0)
}

fn write_paragraph(
    out: &mut String,
    lines: &[&TextLine],
    page_w: f32,
    content_w: f32,
    gap_after: f32,
) {
    let first = lines[0];
    let last = lines[lines.len() - 1];
    let size = first.max_size();
    let line_x0 = first.x0.min(last.x0);
    let line_x1 = first.x1.max(last.x1);
    let left_gap = line_x0 - MARGIN_PT;
    let right_gap = (page_w - MARGIN_PT) - line_x1;
    // 只有左右留白接近且明显离开左页边距时才算居中，避免把左对齐正文误判为居中
    let align = if left_gap > 6.0 && (left_gap - right_gap).abs() <= 18.0 {
        "center"
    } else if right_gap.abs() <= 14.0 && left_gap > content_w * 0.5 && left_gap > 40.0 {
        "right"
    } else {
        "left"
    };
    let indent_pt = if align == "left" {
        (line_x0 - MARGIN_PT).clamp(0.0, content_w * 0.55)
    } else {
        0.0
    };
    let after_tw = (gap_after * TWIPS_PER_PT).clamp(0.0, 600.0).round() as i32
        + if size >= 16.0 { 120 } else { 60 };
    let line_tw = ((size * 1.38).max(size + 1.8) * TWIPS_PER_PT).round() as i32;
    let _ = write!(
        out,
        "<w:p><w:pPr><w:jc w:val=\"{align}\"/><w:spacing w:before=\"0\" w:after=\"{after_tw}\" w:line=\"{line_tw}\" w:lineRule=\"atLeast\"/>"
    );
    if indent_pt > 0.5 {
        let _ = write!(
            out,
            "<w:ind w:left=\"{}\"/>",
            (indent_pt * TWIPS_PER_PT).round() as i32
        );
    }
    out.push_str("</w:pPr>");
    for (li, line) in lines.iter().enumerate() {
        if li > 0 {
            let prev = lines[li - 1].runs.last().and_then(|r| r.text.chars().last());
            let next = line.runs.first().and_then(|r| r.text.chars().next());
            if let (Some(p), Some(n)) = (prev, next) {
                if !p.is_whitespace() && !n.is_whitespace() && !is_cjk(p) && !is_cjk(n) {
                    if let Some(r) = line.runs.first() {
                        write_run(out, &TextRun { text: " ".into(), ..r.clone() });
                    }
                }
            }
        }
        for run in &line.runs {
            write_run(out, run);
        }
    }
    out.push_str("</w:p>");
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

fn write_run(out: &mut String, r: &TextRun) {
    if r.text.is_empty() {
        return;
    }
    let sz = (r.size * 2.0).round().clamp(8.0, 400.0) as i32;
    let font = xml_escape(&r.font);
    out.push_str("<w:r><w:rPr>");
    let _ = write!(
        out,
        "<w:rFonts w:ascii=\"{font}\" w:hAnsi=\"{font}\" w:eastAsia=\"{font}\" w:cs=\"{font}\"/>"
    );
    if r.bold {
        out.push_str("<w:b/><w:bCs/>");
    }
    if r.italic {
        out.push_str("<w:i/><w:iCs/>");
    }
    let _ = write!(
        out,
        "<w:color w:val=\"{:02X}{:02X}{:02X}\"/>",
        r.color[0], r.color[1], r.color[2]
    );
    let _ = write!(out, "<w:sz w:val=\"{sz}\"/><w:szCs w:val=\"{sz}\"/>");
    out.push_str("</w:rPr>");
    let _ = write!(
        out,
        "<w:t xml:space=\"preserve\">{}</w:t></w:r>",
        xml_escape(&r.text)
    );
}

fn write_table(out: &mut String, t: &Table) {
    let total_tw =
        ((t.xs.last().copied().unwrap_or(t.x + t.w) - t.xs[0]) * TWIPS_PER_PT).max(1200.0);
    out.push_str("<w:tbl><w:tblPr>");
    let _ = write!(
        out,
        "<w:tblW w:w=\"{}\" w:type=\"dxa\"/><w:tblLayout w:type=\"fixed\"/>",
        total_tw.round() as i32
    );
    out.push_str("<w:tblBorders>");
    for edge in ["top", "left", "bottom", "right", "insideH", "insideV"] {
        let _ = write!(
            out,
            "<w:{edge} w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"9AA3AD\"/>"
        );
    }
    out.push_str(concat!(
        "</w:tblBorders><w:tblCellMar>",
        "<w:top w:w=\"40\" w:type=\"dxa\"/><w:left w:w=\"80\" w:type=\"dxa\"/>",
        "<w:bottom w:w=\"40\" w:type=\"dxa\"/><w:right w:w=\"80\" w:type=\"dxa\"/>",
        "</w:tblCellMar></w:tblPr><w:tblGrid>"
    ));
    for w in t.xs.windows(2) {
        let col_tw = ((w[1] - w[0]).max(2.0) * TWIPS_PER_PT).round() as i32;
        let _ = write!(out, "<w:gridCol w:w=\"{col_tw}\"/>");
    }
    out.push_str("</w:tblGrid>");
    let rows = t.rows();
    let cols = t.cols();
    for r in 0..rows {
        out.push_str("<w:tr>");
        if r == 0 {
            out.push_str("<w:trPr><w:tblHeader/></w:trPr>");
        }
        let mut c = 0usize;
        while c < cols {
            // 找覆盖 (r,c) 的单元格（可能是跨行合并的 origin）
            let Some(cell) = t.cells.iter().find(|cell| {
                r >= cell.row
                    && r < cell.row + cell.row_span
                    && c >= cell.col
                    && c < cell.col + cell.col_span
            }) else {
                out.push_str(
                    "<w:tc><w:tcPr><w:tcW w:w=\"0\" w:type=\"auto\"/></w:tcPr><w:p/></w:tc>",
                );
                c += 1;
                continue;
            };
            if c > cell.col {
                c += 1;
                continue;
            }
            let span_w: f32 = (cell.col..(cell.col + cell.col_span).min(cols))
                .filter_map(|i| t.xs.get(i + 1).zip(t.xs.get(i)).map(|(b, a)| b - a))
                .sum();
            let tc_w = (span_w.max(4.0) * TWIPS_PER_PT).round() as i32;
            out.push_str("<w:tc><w:tcPr>");
            let _ = write!(out, "<w:tcW w:w=\"{tc_w}\" w:type=\"dxa\"/>");
            if cell.col_span > 1 {
                let _ = write!(out, "<w:gridSpan w:val=\"{}\"/>", cell.col_span);
            }
            if cell.row_span > 1 {
                if r == cell.row {
                    out.push_str("<w:vMerge w:val=\"restart\"/>");
                } else {
                    out.push_str("<w:vMerge/>");
                }
            }
            out.push_str("</w:tcPr>");
            if r > cell.row || cell.paragraphs.is_empty() {
                out.push_str("<w:p><w:pPr><w:spacing w:before=\"20\" w:after=\"20\"/></w:pPr></w:p>");
            } else {
                for para in &cell.paragraphs {
                    let p_text = runs_text(para);
                    let align = if r == 0 {
                        "center"
                    } else if p_text.trim().parse::<f64>().is_ok() {
                        "right"
                    } else {
                        "left"
                    };
                    let max_sz = para.iter().map(|x| x.size).fold(8.0_f32, f32::max);
                    let _ = write!(
                        out,
                        "<w:p><w:pPr><w:jc w:val=\"{align}\"/><w:spacing w:before=\"20\" w:after=\"20\" w:line=\"{}\" w:lineRule=\"atLeast\"/></w:pPr>",
                        ((max_sz * 1.35) * TWIPS_PER_PT).round() as i32
                    );
                    for run in para {
                        write_run(out, run);
                    }
                    out.push_str("</w:p>");
                }
            }
            out.push_str("</w:tc>");
            c += cell.col_span.max(1);
        }
        out.push_str("</w:tr>");
    }
    out.push_str("</w:tbl>");
}

fn fit_image(im: &ImageItem, max_w: f32) -> (f32, f32) {
    let w = im.w.max(4.0);
    let h = im.h.max(4.0);
    if w > max_w {
        (max_w, h * max_w / w)
    } else {
        (w, h)
    }
}

fn write_image_para(
    out: &mut String,
    rid: &str,
    doc_pr_id: u32,
    im: &ImageItem,
    w_pt: f32,
    h_pt: f32,
    page_w: f32,
    content_w: f32,
) {
    let cx = (w_pt * EMU_PER_PT).round() as i64;
    let cy = (h_pt * EMU_PER_PT).round() as i64;
    let align = if (im.x + im.w * 0.5 - page_w * 0.5).abs() < page_w * 0.1 {
        "center"
    } else {
        "left"
    };
    let indent = if align == "left" {
        (im.x - MARGIN_PT).clamp(0.0, content_w * 0.4)
    } else {
        0.0
    };
    let _ = write!(out, "<w:p><w:pPr><w:jc w:val=\"{align}\"/>");
    if indent > 0.5 {
        let _ = write!(
            out,
            "<w:ind w:left=\"{}\"/>",
            (indent * TWIPS_PER_PT).round() as i32
        );
    }
    out.push_str("<w:spacing w:before=\"60\" w:after=\"80\"/></w:pPr><w:r><w:drawing>");
    let _ = write!(
        out,
        concat!(
            "<wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">",
            "<wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:docPr id=\"{doc_pr_id}\" name=\"Picture {doc_pr_id}\"/>",
            "<wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect=\"1\"/></wp:cNvGraphicFramePr>",
            "<a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">",
            "<pic:pic><pic:nvPicPr><pic:cNvPr id=\"{doc_pr_id}\" name=\"image{doc_pr_id}.png\"/><pic:cNvPicPr/></pic:nvPicPr>",
            "<pic:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>",
            "<pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>",
            "<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>",
            "</a:graphicData></a:graphic></wp:inline>"
        ),
        cx = cx,
        cy = cy,
        doc_pr_id = doc_pr_id,
        rid = rid,
    );
    out.push_str("</w:drawing></w:r></w:p>");
}