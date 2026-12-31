// SPDX-License-Identifier: Apache-2.0

use std::io::Write as _;
use std::sync::Arc;

use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RenderedPage};

fn render(pdf: Vec<u8>) -> RenderedPage {
    let mut renderer = PageRenderer::new(Arc::new(pdf), RenderConfig::default().on_screen());
    let page = renderer.render(RenderRequest {
        scale: 1.0,
        ..Default::default()
    });
    assert!(page.error.is_none(), "{:?}", page.error);
    page
}

fn pixel(page: &RenderedPage, x: u32, y: u32) -> [u8; 4] {
    let start = ((y * page.width + x) * 4) as usize;
    page.rgba[start..start + 4].try_into().unwrap()
}

fn object(pdf: &mut Vec<u8>, id: usize, body: &[u8]) -> usize {
    let offset = pdf.len();
    writeln!(pdf, "{id} 0 obj").unwrap();
    pdf.extend_from_slice(body);
    pdf.extend_from_slice(b"\nendobj\n");
    offset
}

fn stream(attributes: &str, data: &[u8]) -> Vec<u8> {
    let mut body = format!("<< /Length {} {attributes} >>\nstream\n", data.len()).into_bytes();
    body.extend_from_slice(data);
    body.extend_from_slice(b"\nendstream");
    body
}

fn pdf(objects: &[&[u8]]) -> (Vec<u8>, usize) {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let offsets: Vec<_> = objects
        .iter()
        .enumerate()
        .map(|(i, body)| object(&mut bytes, i + 1, body))
        .collect();
    let xref = bytes.len();
    write!(
        bytes,
        "xref\n0 {}\n0000000000 65535 f \n",
        offsets.len() + 1
    )
    .unwrap();
    for offset in offsets {
        writeln!(bytes, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        bytes,
        "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        objects.len() + 1
    )
    .unwrap();
    (bytes, xref)
}

fn hybrid_revision(bytes: &mut Vec<u8>, prev: usize, height: u32, decoy: bool) {
    let pages = format!("<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 100 {height}] >>");
    let contents = object(bytes, 4, &stream("", b"1 0 0 rg 10 5 80 20 re f"));
    let compressed = format!("2 0 {pages}");
    let obj_stream = object(
        bytes,
        5,
        &stream("/Type /ObjStm /First 4 /N 1", compressed.as_bytes()),
    );
    let mut entries = vec![2, 0, 0, 0, 5, 0];
    entries.push(1);
    entries.extend_from_slice(&u32::try_from(contents).unwrap().to_be_bytes());
    entries.push(0);
    let attrs = format!("/Type /XRef /Size 7 /Index [2 1 4 1] /W [1 4 1] /Prev {prev}");
    let supplement = object(bytes, 6, &stream(&attrs, &entries));
    if decoy {
        // The supplement's object offset is authoritative. A repair scan would
        // see this later duplicate object, which has no paint stream.
        object(bytes, 4, b"<< >>");
    } else {
        object(
            bytes,
            2,
            b"<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 100 50] >>",
        );
    }
    let xref = bytes.len();
    writeln!(
        bytes,
        "xref\n5 2\n{obj_stream:010} 00000 n \n{supplement:010} 00000 n \n\
         trailer << /Size 7 /Root 1 0 R /XRefStm {supplement} /Prev {prev} >>\n\
         startxref\n{xref}\n%%EOF"
    )
    .unwrap();
}

fn hybrid_document(height: u32, decoy: bool) -> RenderedPage {
    let (mut bytes, prev) = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 100 50] >>",
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>",
        &stream("", b"0 0 1 rg 10 5 80 20 re f"),
    ]);
    hybrid_revision(&mut bytes, prev, height, decoy);
    render(bytes)
}

#[test]
fn hybrid_revision_preserves_updated_inherited_page_bounds() {
    let page = hybrid_document(100, false);
    assert_eq!((page.width, page.height), (100, 100));
    assert_eq!(pixel(&page, 50, 85), [255, 0, 0, 255]);
    assert_eq!(pixel(&page, 50, 35), [255; 4]);
}

#[test]
fn hybrid_revision_uses_stream_offset_for_vector_art() {
    let page = hybrid_document(50, true);
    assert_eq!(pixel(&page, 50, 35), [255, 0, 0, 255]);
    assert_eq!(pixel(&page, 50, 15), [255; 4]);
}

#[test]
fn tiling_wraps_art_outside_both_steps_and_clips_at_bbox() {
    let (bytes, _) = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 4 0 R \
          /Resources << /Pattern << /P 5 0 R >> >> >>",
        &stream("", b"/Pattern cs /P scn 0 0 40 40 re f"),
        &stream(
            "/Type /Pattern /PatternType 1 /TilingType 1 /PaintType 1 \
             /BBox [0 0 13 13] /XStep 10 /YStep 10 /Resources << >>",
            b"1 0 0 rg 10 10 5 5 re f",
        ),
    ]);
    let page = render(bytes);
    assert_eq!(pixel(&page, 11, 18), [255, 0, 0, 255]);
    assert_eq!(pixel(&page, 21, 28), [255, 0, 0, 255]);
    assert_eq!(pixel(&page, 14, 18), [255; 4]);
    assert_eq!(pixel(&page, 11, 15), [255; 4]);
}

#[test]
fn unembedded_unijis_ucs2_retains_unassigned_codes_and_advances() {
    let (bytes, _) = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 60] /Contents 4 0 R \
          /Resources << /Font << /F 5 0 R >> >> >>",
        &stream("", b"BT /F 16 Tf 10 20 Td <3042505E3042> Tj ET"),
        b"<< /Type /Font /Subtype /Type0 /BaseFont /KozMinPr6N-Regular \
          /Encoding /UniJIS-UCS2-H /DescendantFonts [6 0 R] >>",
        b"<< /Type /Font /Subtype /CIDFontType0 /BaseFont /KozMinPr6N-Regular \
          /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 6 >> \
          /FontDescriptor 7 0 R /DW 1000 >>",
        b"<< /Type /FontDescriptor /FontName /KozMinPr6N-Regular /Flags 6 \
          /FontBBox [-200 -331 1100 950] /Ascent 880 /Descent -120 /ItalicAngle 0 /StemV 80 >>",
    ]);
    let page = render(bytes.clone());
    assert!((44..56).any(|x| (23..42).any(|y| pixel(&page, x, y)[0] < 128)));
    let mut renderer = PageRenderer::new(Arc::new(bytes), RenderConfig::default().on_screen());
    let page = renderer.render(RenderRequest {
        kind: pdfcraft_render::RequestKind::Text,
        ..Default::default()
    });
    let text = page.text.unwrap();
    assert_eq!(text.plain_text().trim(), "あ偞あ");
    assert_eq!(text.glyphs.len(), 3);
    assert!((text.glyphs[2].rect[0] - 42.0).abs() < 0.1);
}

#[test]
fn unembedded_vertical_font_turns_dash_and_keeps_kana_upright() {
    let (bytes, _) = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 110] /Contents 4 0 R \
          /Resources << /Font << /F 5 0 R >> >> >>",
        &stream("", b"BT /F 34 Tf 50 100 Td <20153042> Tj ET"),
        b"<< /Type /Font /Subtype /Type0 /BaseFont /VerticalTest \
          /Encoding /UniJIS-UTF16-V /DescendantFonts [6 0 R] >>",
        b"<< /Type /Font /Subtype /CIDFontType0 /BaseFont /VerticalTest \
          /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 6 >> \
          /FontDescriptor 7 0 R /DW 1000 >>",
        b"<< /Type /FontDescriptor /FontName /VerticalTest /Flags 4 \
          /FontBBox [0 -120 1000 880] /ItalicAngle 0 /Ascent 880 /Descent -120 /StemV 80 >>",
    ]);
    let page = render(bytes);
    let bounds = |rows: std::ops::Range<u32>| {
        let ink: Vec<_> = rows
            .flat_map(|y| (15..85).map(move |x| (x, y)))
            .filter(|&(x, y)| pixel(&page, x, y)[0] < 128)
            .collect();
        let width = ink.iter().map(|p| p.0).max().unwrap() - ink.iter().map(|p| p.0).min().unwrap();
        let height =
            ink.iter().map(|p| p.1).max().unwrap() - ink.iter().map(|p| p.1).min().unwrap();
        (width, height)
    };
    let (dash_width, dash_height) = bounds(0..44);
    assert!(
        dash_width < 8 && dash_height >= 20,
        "{dash_width}×{dash_height}"
    );
    let (kana_width, kana_height) = bounds(44..80);
    assert!(
        kana_width >= 20 && kana_height >= 20,
        "{kana_width}×{kana_height}"
    );
}

#[cfg(any(target_os = "macos", windows))]
fn unembedded_arabic(expected: &str, unicode: &str) {
    let mapping = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
         /CMapType 2 def /CMapName /Test def \
         1 begincodespacerange <00> <FF> endcodespacerange \
         1 beginbfchar <01> <{unicode}> endbfchar endcmap \
         CMapName currentdict /CMap defineresource pop end end"
    );
    let (bytes, _) = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 60] /Contents 4 0 R \
          /Resources << /Font << /F 5 0 R >> >> >>",
        &stream("", b"BT /F 25 Tf 10 20 Td <0101> Tj ET"),
        b"<< /Type /Font /Subtype /TrueType /BaseFont /AbcArabic /FontDescriptor 6 0 R \
          /FirstChar 1 /LastChar 1 /Widths [1000] /ToUnicode 7 0 R >>",
        b"<< /Type /FontDescriptor /FontName /AbcArabic /Flags 32 \
          /FontBBox [-42 -244 755 1028] /Ascent 760 /Descent -240 /ItalicAngle 0 /StemV 80 >>",
        &stream("", mapping.as_bytes()),
    ]);
    let page = render(bytes.clone());
    let ink = |x: u32| (20..48).any(|y| (x..x + 20).any(|x| pixel(&page, x, y)[0] < 128));
    assert!(ink(10) && ink(35) && !ink(60));
    let mut renderer = PageRenderer::new(Arc::new(bytes), RenderConfig::default().on_screen());
    let page = renderer.render(RenderRequest {
        kind: pdfcraft_render::RequestKind::Text,
        ..Default::default()
    });
    let text = page.text.unwrap();
    assert!(text.plain_text().contains(expected));
    assert_eq!(text.glyphs.len(), 2);
    let distance = (text.glyphs[0].rect[0] - text.glyphs[1].rect[0]).abs();
    assert!((distance - 25.0).abs() < 0.1);
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn unembedded_arabic_paints_explicit_presentation_form() {
    unembedded_arabic("ﺄ", "FE84");
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn unembedded_arabic_shapes_a_multi_character_code_as_one_glyph() {
    unembedded_arabic("لا", "06440627");
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn unembedded_symbolic_chinese_font_recovers_gbk_pairs_from_winansi() {
    let widths = vec!["500"; 256].join(" ");
    let font = format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /#BA#DA#CC#E5 /Encoding /WinAnsiEncoding \
         /FirstChar 0 /LastChar 255 /Widths [{widths}] /FontDescriptor 6 0 R >>"
    );
    let (bytes, _) = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 60] /Contents 4 0 R \
          /Resources << /Font << /F 5 0 R >> >> >>",
        &stream("", b"BT /F 22 Tf 10 20 Td <C8ABCAC0> Tj ET"),
        font.as_bytes(),
        b"<< /Type /FontDescriptor /FontName /#BA#DA#CC#E5 /Flags 4 \
          /FontBBox [0 -200 1000 1000] /Ascent 1000 /Descent -200 /ItalicAngle 0 /StemV 100 >>",
    ]);
    let page = render(bytes.clone());
    for left in [10, 32] {
        let ink = (19..43)
            .flat_map(|y| (left..left + 22).map(move |x| (x, y)))
            .filter(|&(x, y)| pixel(&page, x, y)[0] < 128)
            .count();
        assert!(
            ink > 50,
            "expected a Han glyph in the cell at {left}, found {ink} ink pixels"
        );
    }
    let mut renderer = PageRenderer::new(Arc::new(bytes), RenderConfig::default().on_screen());
    let page = renderer.render(RenderRequest {
        kind: pdfcraft_render::RequestKind::Text,
        ..Default::default()
    });
    let text = page.text.unwrap();
    assert_eq!(text.plain_text().trim(), "全世");
    assert_eq!(text.glyphs.len(), 2);
    assert!((text.glyphs[1].rect[0] - 32.0).abs() < 0.1);
}

#[test]
fn nested_group_knocks_out_its_shape_before_applying_opacity() {
    let (bytes, _) = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 80] /Contents 4 0 R \
          /Resources << /XObject << /Outer 5 0 R >> >> >>",
        &stream("", b"1 1 1 rg 0 0 100 80 re f /Outer Do"),
        &stream(
            "/Type /XObject /Subtype /Form /BBox [10 10 90 70] \
             /Group << /S /Transparency /I true /K true >> \
             /Resources << /XObject << /Inner 6 0 R >> \
                           /ExtGState << /Half << /ca 0.5 /CA 0.5 >> >> >>",
            b"1 0 0 rg 10 10 80 60 re f q /Half gs /Inner Do Q",
        ),
        &stream(
            "/Type /XObject /Subtype /Form /BBox [30 20 80 60] \
             /Group << /S /Transparency /I true >> /Resources << >>",
            b"0 0 1 rg 30 20 50 40 re f",
        ),
    ]);
    let page = render(bytes);
    assert_eq!(pixel(&page, 20, 40), [255, 0, 0, 255]);
    let [red, green, blue, alpha] = pixel(&page, 50, 40);
    // ISO 32000-1 §§11.4.8, 11.6.4.3: alpha is opacity by default. The inner
    // shape knocks out red, then half-opaque blue composites over white.
    assert!(red.abs_diff(128) <= 1 && green.abs_diff(128) <= 1);
    assert_eq!((blue, alpha), (255, 255));
}

#[test]
fn overlapping_tiling_cells_paint_in_pattern_space_order() {
    let (bytes, _) = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 20 20] /Contents 4 0 R \
          /Resources << /Pattern << /P 5 0 R >> >> >>",
        &stream("", b"/Pattern cs /P scn 0 0 20 20 re f"),
        &stream(
            "/Type /Pattern /PatternType 1 /TilingType 1 /PaintType 1 \
             /BBox [0 0 20 20] /XStep 10 /YStep 10 /Resources << >>",
            b"1 0 0 rg 0 0 10 10 re f 0 0 1 rg 10 10 10 10 re f",
        ),
    ]);
    let page = render(bytes);
    // Blue from the copy at (-10,-10) is underneath red at (0,0), and so on.
    for (x, y) in [(5, 5), (15, 5), (5, 15), (15, 15)] {
        assert_eq!(pixel(&page, x, y), [255, 0, 0, 255]);
    }
}
