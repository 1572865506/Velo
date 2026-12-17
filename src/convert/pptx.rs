//! PDF → PPTX：每页 PDF 对应一张幻灯片；文字为可编辑文本框、图片为独立图片对象、
//! 表格为 PowerPoint 原生表格（a:tbl，含合并单元格），并按原页面坐标绝对定位。

use super::extract::{Block, ImageItem, ShapeItem, Table, TextLine, TextRun};
use super::xml_escape;
use super::zip::ZipBuilder;
use super::ExtractedDoc;
use std::fmt::Write as _;

const EMU_PER_PT: f32 = 12700.0;

struct SlideMedia {
    rid: String,
    target: String,
    data: Vec<u8>,
}

pub fn build_pptx(doc: &ExtractedDoc, title: &str) -> Vec<u8> {
    let first = doc.pages.first();
    let slide_w = first.map(|p| p.width).unwrap_or(595.0);
    let slide_h = first.map(|p| p.height).unwrap_or(842.0);
    let cx = (slide_w * EMU_PER_PT).round() as i64;
    let cy = (slide_h * EMU_PER_PT).round() as i64;

    let mut slide_xmls: Vec<String> = Vec::new();
    let mut slide_rels: Vec<String> = Vec::new();
    let mut slide_media: Vec<Vec<SlideMedia>> = Vec::new();
    let mut next_media = 1u32;

    for page in &doc.pages {
        let sx = slide_w / page.width.max(1.0);
        let sy = slide_h / page.height.max(1.0);
        let scale = sx.min(sy);
        let off_x = (slide_w - page.width * scale) * 0.5;
        let off_y = (slide_h - page.height * scale) * 0.5;
        let map_x = |x: f32| off_x + x * scale;
        let map_y = |y: f32| off_y + y * scale;
        let map_w = |w: f32| (w * scale).max(0.5);
        let map_h = |h: f32| (h * scale).max(0.5);

        let mut sp_tree = String::new();
        let mut shape_id = 2u32;
        let mut media: Vec<SlideMedia> = Vec::new();

        // 表格包围盒：矢量路径里属于表格边框的线不再重复画一遍
        let table_boxes: Vec<(f32, f32, f32, f32)> = page
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Table(t) => Some((t.x, t.y, t.w, t.h)),
                _ => None,
            })
            .collect();

        // 先画矢量装饰形状（页面背景、分栏色块、图表色块等），置于文字与图片下方
        for s in &page.shapes {
            if table_boxes.iter().any(|&(tx, ty, tw, th)| {
                s.x + s.w * 0.5 >= tx - 3.0
                    && s.x + s.w * 0.5 <= tx + tw + 3.0
                    && s.y + s.h * 0.5 >= ty - 3.0
                    && s.y + s.h * 0.5 <= ty + th + 3.0
            }) {
                continue;
            }
            if let Some(xml) = shape_xml(
                &mut shape_id,
                s,
                map_x(s.x),
                map_y(s.y),
                map_w(s.w),
                map_h(s.h),
            ) {
                sp_tree.push_str(&xml);
            }
        }

        // 按内容顺序输出：图片/文本/表格绝对定位
        for block in &page.blocks {
            match block {
                Block::Image(im) => {
                    let m = add_image(im, &mut media, &mut next_media);
                    let rid = m.rid.clone();
                    media.push(m);
                    let xml = pic_xml(
                        &mut shape_id,
                        &rid,
                        map_x(im.x),
                        map_y(im.y),
                        map_w(im.w),
                        map_h(im.h),
                    );
                    sp_tree.push_str(&xml);
                }
                Block::Text(l) => {
                    let xml = text_box_xml(&mut shape_id, l, map_x, map_y, scale);
                    sp_tree.push_str(&xml);
                }
                Block::Table(t) => {
                    let xml = table_xml(&mut shape_id, t, map_x, map_y, map_w, map_h, scale);
                    sp_tree.push_str(&xml);
                }
            }
        }

        let slide = format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
                "<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
                "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" ",
                "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">",
                "<p:cSld><p:bg><p:bgPr><a:solidFill><a:srgbClr val=\"FFFFFF\"/></a:solidFill>",
                "<a:effectLst/></p:bgPr></p:bg><p:spTree>",
                "<p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>",
                "<p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/>",
                "<a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>",
                "{tree}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"
            ),
            tree = sp_tree
        );
        slide_xmls.push(slide);

        let mut rels = String::from(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
            "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/>"
        ));
        for m in &media {
            let _ = write!(
                rels,
                "<Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/{}\"/>",
                xml_escape(&m.rid),
                xml_escape(&m.target)
            );
        }
        rels.push_str("</Relationships>");
        slide_rels.push(rels);
        slide_media.push(media);
    }

    let slide_count = slide_xmls.len();
    let mut zip = ZipBuilder::new();

    // [Content_Types].xml
    let mut ct = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
        "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
        "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
        "<Default Extension=\"png\" ContentType=\"image/png\"/>",
        "<Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/>",
        "<Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/>",
        "<Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/>",
        "<Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>",
        "<Override PartName=\"/ppt/presProps.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presProps+xml\"/>",
        "<Override PartName=\"/ppt/viewProps.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.viewProps+xml\"/>",
        "<Override PartName=\"/ppt/tableStyles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml\"/>",
        "<Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>",
        "<Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>"
    ));
    for i in 1..=slide_count {
        let _ = write!(ct, "<Override PartName=\"/ppt/slides/slide{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>");
    }
    ct.push_str("</Types>");
    zip.add_deflate("[Content_Types].xml", ct.as_bytes());

    let root_rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/>",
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

    // presentation.xml
    let mut pres = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
        "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" ",
        "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">",
        "<p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst><p:sldIdLst>"
    ));
    for i in 0..slide_count {
        let _ = write!(
            pres,
            "<p:sldId id=\"{}\" r:id=\"rId{}\"/>",
            256 + i,
            i + 2
        );
    }
    let _ = write!(
        pres,
        concat!(
            "</p:sldIdLst><p:sldSz cx=\"{cx}\" cy=\"{cy}\" type=\"custom\"/>",
            "<p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>"
        ),
        cx = cx,
        cy = cy
    );
    zip.add_deflate("ppt/presentation.xml", pres.as_bytes());

    let mut pres_rels = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/>"
    ));
    for i in 0..slide_count {
        let _ = write!(
            pres_rels,
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{}.xml\"/>",
            i + 2,
            i + 1
        );
    }
    let r_props = slide_count + 2;
    let r_view = slide_count + 3;
    let r_table = slide_count + 4;
    let _ = write!(
        pres_rels,
        concat!(
            "<Relationship Id=\"rId{r_props}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/presProps\" Target=\"presProps.xml\"/>",
            "<Relationship Id=\"rId{r_view}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/viewProps\" Target=\"viewProps.xml\"/>",
            "<Relationship Id=\"rId{r_table}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/tableStyles\" Target=\"tableStyles.xml\"/>",
            "</Relationships>"
        ),
        r_props = r_props,
        r_view = r_view,
        r_table = r_table
    );
    zip.add_deflate("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes());

    let pres_props = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<p:presentationPr xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
        "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" ",
        "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"/>"
    );
    zip.add_deflate("ppt/presProps.xml", pres_props.as_bytes());
    let view_props = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<p:viewPr xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
        "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" ",
        "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">",
        "<p:normalViewPr><p:restoredLeft sz=\"15620\"/><p:restoredTop sz=\"94660\"/></p:normalViewPr>",
        "<p:gridSpacing cx=\"72008\" cy=\"72008\"/></p:viewPr>"
    );
    zip.add_deflate("ppt/viewProps.xml", view_props.as_bytes());
    let table_styles = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<a:tblStyleLst xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" def=\"{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}\"/>"
    );
    zip.add_deflate("ppt/tableStyles.xml", table_styles.as_bytes());

    // slideMaster / slideLayout / theme
    let master_xml = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<p:sldMaster xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
        "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" ",
        "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">",
        "<p:cSld><p:spTree>",
        "<p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>",
        "<p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/>",
        "<a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>",
        "</p:spTree></p:cSld>",
        "<p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" ",
        "accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" ",
        "accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>",
        "<p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst>",
        "<p:txStyles><p:titleStyle><a:lvl1pPr><a:defRPr sz=\"4400\"/></a:lvl1pPr></p:titleStyle>",
        "<p:bodyStyle><a:lvl1pPr><a:defRPr sz=\"1800\"/></a:lvl1pPr></p:bodyStyle>",
        "<p:otherStyle><a:lvl1pPr><a:defRPr sz=\"1800\"/></a:lvl1pPr></p:otherStyle></p:txStyles>",
        "</p:sldMaster>"
    );
    zip.add_deflate("ppt/slideMasters/slideMaster1.xml", master_xml.as_bytes());
    let master_rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/>",
        "<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"../theme/theme1.xml\"/>",
        "</Relationships>"
    );
    zip.add_deflate(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        master_rels.as_bytes(),
    );
    let layout_xml = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
        "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" ",
        "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" type=\"blank\" preserve=\"1\">",
        "<p:cSld name=\"Blank\"><p:spTree>",
        "<p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>",
        "<p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/>",
        "<a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>",
        "</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"
    );
    zip.add_deflate("ppt/slideLayouts/slideLayout1.xml", layout_xml.as_bytes());
    let layout_rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/>",
        "</Relationships>"
    );
    zip.add_deflate(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        layout_rels.as_bytes(),
    );
    zip.add_deflate("ppt/theme/theme1.xml", theme_xml().as_bytes());

    for (i, xml) in slide_xmls.iter().enumerate() {
        zip.add_deflate(&format!("ppt/slides/slide{}.xml", i + 1), xml.as_bytes());
        zip.add_deflate(
            &format!("ppt/slides/_rels/slide{}.xml.rels", i + 1),
            slide_rels[i].as_bytes(),
        );
    }
    for media in &slide_media {
        for m in media {
            zip.add_store(&format!("ppt/media/{}", m.target), &m.data);
        }
    }
    zip.finish()
}

fn add_image(im: &ImageItem, media: &mut Vec<SlideMedia>, next_media: &mut u32) -> SlideMedia {
    let name = format!("image{}.png", *next_media);
    *next_media += 1;
    let rid = format!("rId{}", media.len() + 2);
    SlideMedia {
        rid,
        target: name,
        data: im.data.clone(),
    }
}

fn emu(v: f32) -> i64 {
    (v * EMU_PER_PT).round() as i64
}

fn shape_xml(
    id: &mut u32,
    s: &ShapeItem,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> Option<String> {
    let fill = s.fill.or_else(|| if s.line.is_some() { s.stroke } else { None });
    let stroke = if s.line.is_some() { None } else { s.stroke };
    if fill.is_none() && stroke.is_none() {
        return None;
    }
    let (w, h) = if s.line.is_some() {
        (w.max(0.5), h.max(0.5))
    } else {
        (w.max(1.0), h.max(1.0))
    };
    let nid = *id;
    *id += 1;
    let mut fill_xml = String::from("<a:noFill/>");
    if let Some(c) = fill {
        fill_xml = format!(
            "<a:solidFill><a:srgbClr val=\"{:02X}{:02X}{:02X}\"/></a:solidFill>",
            c[0], c[1], c[2]
        );
    }
    let mut ln_xml = String::from("<a:ln><a:noFill/></a:ln>");
    if let Some(c) = stroke {
        ln_xml = format!(
            "<a:ln w=\"9525\"><a:solidFill><a:srgbClr val=\"{:02X}{:02X}{:02X}\"/></a:solidFill></a:ln>",
            c[0], c[1], c[2]
        );
    }
    Some(format!(
        concat!(
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{nid}\" name=\"Shape {nid}\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>",
            "<p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>",
            "<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom>{fill}{ln}</p:spPr></p:sp>"
        ),
        nid = nid,
        x = emu(x),
        y = emu(y),
        cx = emu(w),
        cy = emu(h),
        fill = fill_xml,
        ln = ln_xml
    ))
}

fn pic_xml(id: &mut u32, rid: &str, x: f32, y: f32, w: f32, h: f32) -> String {
    let nid = *id;
    *id += 1;
    format!(
        concat!(
            "<p:pic><p:nvPicPr><p:cNvPr id=\"{nid}\" name=\"Picture {nid}\"/>",
            "<p:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></p:cNvPicPr><p:nvPr/></p:nvPicPr>",
            "<p:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>",
            "<p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>",
            "<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>"
        ),
        nid = nid,
        rid = rid,
        x = emu(x),
        y = emu(y),
        cx = emu(w),
        cy = emu(h)
    )
}

fn run_xml(r: &TextRun, scale: f32) -> String {
    if r.text.is_empty() {
        return String::new();
    }
    let sz = (r.size * scale * 100.0).round().clamp(100.0, 40000.0) as i32;
    let b = if r.bold { " b=\"1\"" } else { " b=\"0\"" };
    let i = if r.italic { " i=\"1\"" } else { " i=\"0\"" };
    format!(
        concat!(
            "<a:r><a:rPr lang=\"zh-CN\" sz=\"{sz}\"{b}{i} dirty=\"0\">",
            "<a:solidFill><a:srgbClr val=\"{r:02X}{g:02X}{b2:02X}\"/></a:solidFill>",
            "<a:latin typeface=\"{font}\"/><a:ea typeface=\"{font}\"/></a:rPr>",
            "<a:t xml:space=\"preserve\">{text}</a:t></a:r>"
        ),
        sz = sz,
        b = b,
        i = i,
        r = r.color[0],
        g = r.color[1],
        b2 = r.color[2],
        font = xml_escape(&r.font),
        text = xml_escape(&r.text)
    )
}

fn text_box_xml<FX: Fn(f32) -> f32, FY: Fn(f32) -> f32>(
    id: &mut u32,
    l: &TextLine,
    map_x: FX,
    map_y: FY,
    scale: f32,
) -> String {
    let nid = *id;
    *id += 1;
    let x = map_x(l.x0);
    let y = map_y(l.y0 - l.max_size() * 0.08);
    let w = ((l.x1 - l.x0) * scale).max(8.0) + 8.0;
    let h = ((l.y1 - l.y0) * scale).max(l.max_size() * scale * 1.35) + 2.0;
    let mut runs = String::new();
    for r in &l.runs {
        runs.push_str(&run_xml(r, 1.0));
    }
    format!(
        concat!(
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{nid}\" name=\"TextBox {nid}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr>",
            "<p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>",
            "<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/><a:ln><a:noFill/></a:ln></p:spPr>",
            "<p:txBody><a:bodyPr wrap=\"none\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\" anchor=\"t\"><a:noAutofit/></a:bodyPr>",
            "<a:lstStyle/><a:p><a:pPr algn=\"l\"/>{runs}</a:p></p:txBody></p:sp>"
        ),
        nid = nid,
        x = emu(x),
        y = emu(y),
        cx = emu(w),
        cy = emu(h),
        runs = runs
    )
}

#[allow(clippy::too_many_arguments)]
fn table_xml<FX: Fn(f32) -> f32, FY: Fn(f32) -> f32, FW: Fn(f32) -> f32, FH: Fn(f32) -> f32>(
    id: &mut u32,
    t: &Table,
    map_x: FX,
    map_y: FY,
    map_w: FW,
    map_h: FH,
    scale: f32,
) -> String {
    let nid = *id;
    *id += 1;
    let x = map_x(t.x);
    let y = map_y(t.y);
    let w = map_w(t.w).max(10.0);
    let h = map_h(t.h).max(8.0);
    let cols = t.cols();
    let rows = t.rows();
    let mut xml = format!(
        concat!(
            "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"{nid}\" name=\"Table {nid}\"/>",
            "<p:cNvGraphicFramePr><a:graphicFrameLocks noGrp=\"1\"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr>",
            "<p:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></p:xfrm>",
            "<a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\">",
            "<a:tbl><a:tblPr firstRow=\"1\" bandRow=\"1\"/><a:tblGrid>"
        ),
        nid = nid,
        x = emu(x),
        y = emu(y),
        cx = emu(w),
        cy = emu(h)
    );
    for c in 0..cols {
        let cw = map_w(t.xs.get(c + 1).copied().unwrap_or(t.x + t.w) - t.xs.get(c).copied().unwrap_or(t.x));
        let _ = write!(xml, "<a:gridCol w=\"{}\"/>", emu(cw.max(2.0)));
    }
    xml.push_str("</a:tblGrid>");
    for r in 0..rows {
        let rh = map_h(t.ys.get(r + 1).copied().unwrap_or(t.y + t.h) - t.ys.get(r).copied().unwrap_or(t.y));
        let _ = write!(xml, "<a:tr h=\"{}\">", emu(rh.max(6.0)));
        let mut c = 0usize;
        while c < cols {
            let Some(cell) = t.cells.iter().find(|cell| {
                r >= cell.row
                    && r < cell.row + cell.row_span
                    && c >= cell.col
                    && c < cell.col + cell.col_span
            }) else {
                xml.push_str("<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang=\"zh-CN\"/></a:p></a:txBody><a:tcPr/></a:tc>");
                c += 1;
                continue;
            };
            let is_origin = r == cell.row && c == cell.col;
            if !is_origin {
                let mut attrs = String::new();
                if r > cell.row {
                    attrs.push_str(" vMerge=\"1\"");
                }
                if c > cell.col {
                    attrs.push_str(" hMerge=\"1\"");
                }
                let _ = write!(
                    xml,
                    "<a:tc{}><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang=\"zh-CN\"/></a:p></a:txBody><a:tcPr/></a:tc>",
                    attrs
                );
                c += 1;
                continue;
            }
            let mut attrs = String::new();
            if cell.col_span > 1 {
                let _ = write!(attrs, " gridSpan=\"{}\"", cell.col_span);
            }
            if cell.row_span > 1 {
                let _ = write!(attrs, " rowSpan=\"{}\"", cell.row_span);
            }
            let fill = if cell.row == 0 {
                "<a:solidFill><a:srgbClr val=\"DCE6F1\"/></a:solidFill>"
            } else {
                ""
            };
            let bold = cell.row == 0;
            let mut body = String::new();
            if cell.paragraphs.is_empty() {
                body.push_str("<a:p><a:endParaRPr lang=\"zh-CN\"/></a:p>");
            } else {
                for para in &cell.paragraphs {
                    let mut runs = String::new();
                    for r in para {
                        let sz = (r.size * scale * 100.0).round().clamp(100.0, 40000.0) as i32;
                        let b = if r.bold || bold { " b=\"1\"" } else { " b=\"0\"" };
                        let it = if r.italic { " i=\"1\"" } else { " i=\"0\"" };
                        let _ = write!(
                            runs,
                            concat!(
                                "<a:r><a:rPr lang=\"zh-CN\" sz=\"{sz}\"{b}{it} dirty=\"0\">",
                                "<a:solidFill><a:srgbClr val=\"{cr:02X}{cg:02X}{cb:02X}\"/></a:solidFill>",
                                "<a:latin typeface=\"{font}\"/><a:ea typeface=\"{font}\"/></a:rPr>",
                                "<a:t xml:space=\"preserve\">{text}</a:t></a:r>"
                            ),
                            sz = sz,
                            b = b,
                            it = it,
                            cr = r.color[0],
                            cg = r.color[1],
                            cb = r.color[2],
                            font = xml_escape(&r.font),
                            text = xml_escape(&r.text)
                        );
                    }
                    let _ = write!(body, "<a:p>{runs}<a:endParaRPr lang=\"zh-CN\"/></a:p>");
                }
            }
            let border = "<a:lnL w=\"9525\"><a:solidFill><a:srgbClr val=\"9AA3AD\"/></a:solidFill></a:lnL><a:lnR w=\"9525\"><a:solidFill><a:srgbClr val=\"9AA3AD\"/></a:solidFill></a:lnR><a:lnT w=\"9525\"><a:solidFill><a:srgbClr val=\"9AA3AD\"/></a:solidFill></a:lnT><a:lnB w=\"9525\"><a:solidFill><a:srgbClr val=\"9AA3AD\"/></a:solidFill></a:lnB>";
            let _ = write!(
                xml,
                "<a:tc{}><a:txBody><a:bodyPr wrap=\"square\" lIns=\"45720\" tIns=\"22860\" rIns=\"45720\" bIns=\"22860\" anchor=\"ctr\"/><a:lstStyle/>{}</a:txBody><a:tcPr marL=\"45720\" marR=\"45720\" marT=\"22860\" marB=\"22860\" anchor=\"ctr\">{}{}</a:tcPr></a:tc>",
                attrs, body, border, fill
            );
            // 每个网格列都必须输出一个 <a:tc>：合并区域的非左上角用 hMerge / vMerge 占位
            c += 1;
        }
        xml.push_str("</a:tr>");
    }
    xml.push_str("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>");
    xml
}

fn theme_xml() -> String {
    concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Velo\">",
        "<a:themeElements><a:clrScheme name=\"Velo\">",
        "<a:dk1><a:srgbClr val=\"000000\"/></a:dk1><a:lt1><a:srgbClr val=\"FFFFFF\"/></a:lt1>",
        "<a:dk2><a:srgbClr val=\"1F2937\"/></a:dk2><a:lt2><a:srgbClr val=\"F3F4F6\"/></a:lt2>",
        "<a:accent1><a:srgbClr val=\"2563EB\"/></a:accent1><a:accent2><a:srgbClr val=\"14B8A6\"/></a:accent2>",
        "<a:accent3><a:srgbClr val=\"F59E0B\"/></a:accent3><a:accent4><a:srgbClr val=\"EF4444\"/></a:accent4>",
        "<a:accent5><a:srgbClr val=\"8B5CF6\"/></a:accent5><a:accent6><a:srgbClr val=\"EC4899\"/></a:accent6>",
        "<a:hlink><a:srgbClr val=\"2563EB\"/></a:hlink><a:folHlink><a:srgbClr val=\"7C3AED\"/></a:folHlink>",
        "</a:clrScheme><a:fontScheme name=\"Velo\">",
        "<a:majorFont><a:latin typeface=\"Arial\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:majorFont>",
        "<a:minorFont><a:latin typeface=\"Arial\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:minorFont>",
        "</a:fontScheme><a:fmtScheme name=\"Velo\">",
        "<a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>",
        "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>",
        "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst>",
        "<a:lnStyleLst><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:prstDash val=\"solid\"/></a:ln>",
        "<a:ln w=\"19050\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:prstDash val=\"solid\"/></a:ln>",
        "<a:ln w=\"28575\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:prstDash val=\"solid\"/></a:ln></a:lnStyleLst>",
        "<a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle>",
        "<a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>",
        "<a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>",
        "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>",
        "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst>",
        "</a:fmtScheme></a:themeElements><a:objectDefaults/><a:extraClrSchemeLst/></a:theme>"
    )
    .to_string()
}