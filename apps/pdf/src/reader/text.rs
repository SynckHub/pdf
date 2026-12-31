use std::ops::Range;

use pdfcraft_render::{PageRenderer, PageText, RenderRequest, RequestKind};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct TextPoint {
    pub page: usize,
    pub glyph: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TextSelection {
    anchor: TextPoint,
    head: TextPoint,
    pointer: bool,
}

impl TextSelection {
    pub(crate) fn new(anchor: TextPoint, head: TextPoint) -> Self {
        Self {
            anchor,
            head,
            pointer: false,
        }
    }

    pub(crate) fn all(pages: usize) -> Option<Self> {
        Some(Self::new(
            TextPoint { page: 0, glyph: 0 },
            TextPoint {
                page: pages.checked_sub(1)?,
                glyph: usize::MAX,
            },
        ))
    }

    pub(super) fn click(page: usize, glyph: usize, count: usize, text: &PageText) -> Self {
        let span = match count {
            2 => text.word_at(glyph),
            3.. => text.line_at(glyph),
            _ => None,
        };
        let (first, last) = span.unwrap_or((glyph, glyph));
        Self {
            anchor: TextPoint { page, glyph: first },
            head: TextPoint { page, glyph: last },
            pointer: true,
        }
    }

    pub(super) fn extend(self, head: TextPoint) -> Self {
        Self { head, ..self }
    }

    pub(crate) fn pages(self) -> std::ops::RangeInclusive<usize> {
        self.anchor.page.min(self.head.page)..=self.anchor.page.max(self.head.page)
    }

    pub(crate) fn glyphs(self, page: usize, text: &PageText) -> Range<usize> {
        let start = self.anchor.min(self.head);
        let end = self.anchor.max(self.head);
        if !(start.page..=end.page).contains(&page) {
            return 0..0;
        }
        let count = text.glyphs.len();
        let cluster = |glyph| {
            if self.pointer {
                text.pointer_cluster(glyph)
            } else {
                (glyph, glyph)
            }
        };
        let first = if page == start.page {
            cluster(start.glyph).0.min(count)
        } else {
            0
        };
        let last = if page == end.page {
            cluster(end.glyph).1.saturating_add(1).min(count)
        } else {
            count
        };
        first..last.max(first)
    }

    pub(crate) fn copy(self, renderer: &mut PageRenderer) -> Option<String> {
        let mut result = String::new();
        for page in self.pages() {
            let text = renderer.render(text_request(page)).text?;
            if let Some(part) = self.copy_page(page, &text) {
                if !result.is_empty() {
                    result.push_str("\n\n");
                }
                result.push_str(&part);
            }
        }
        Some(result)
    }

    fn copy_page(self, page: usize, text: &PageText) -> Option<String> {
        let slice = self.glyphs(page, text);
        (!slice.is_empty()).then(|| text.text_of(slice))
    }
}

pub(crate) fn text_request(page: usize) -> RenderRequest {
    RenderRequest {
        page,
        kind: RequestKind::Text,
        scale: 1.,
        ..Default::default()
    }
}

#[cfg(all(test, target_os = "macos"))]
mod differential;

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{Document, Object, Stream, dictionary};
    use pdfcraft_engine::Session;
    use pdfcraft_render::text::TextGlyph;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn point(page: usize, glyph: usize) -> TextPoint {
        TextPoint { page, glyph }
    }

    fn fixture(content: &str, unicode: &[(&str, &str)]) -> PageRenderer {
        let mut pdf = Document::with_version("1.7");
        let mut font =
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" };
        if !unicode.is_empty() {
            let mut cmap = format!(
                "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
                 /CMapName /Test def /CMapType 2 def\n\
                 1 begincodespacerange <00> <FF> endcodespacerange\n\
                 {} beginbfchar\n",
                unicode.len()
            );
            for (code, text) in unicode {
                use std::fmt::Write as _;
                writeln!(cmap, "<{code}> <{text}>").unwrap();
            }
            cmap.push_str(
                "endbfchar endcmap CMapName currentdict /CMap defineresource pop end end",
            );
            let cmap = pdf.add_object(Stream::new(dictionary! {}, cmap.into_bytes()));
            font.set("ToUnicode", cmap);
        }
        let font = pdf.add_object(font);
        let courier = pdf.add_object(
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" },
        );
        let stream = pdf.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let pages = pdf.new_object_id();
        let page = pdf.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font, "F2" => courier } },
            "Contents" => stream,
        });
        pdf.objects.insert(
            pages,
            dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }
                .into(),
        );
        let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        pdf.trailer.set("Root", root);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PageRenderer::new(Arc::new(bytes), Default::default())
    }

    fn assert_find_and_copy(renderer: &mut PageRenderer, page: usize, query: &str) {
        let text = renderer.render(text_request(page)).text.unwrap();
        let [hit] = text.find_opts(query, true, false).try_into().unwrap();
        let hit: Range<usize> = hit;
        assert!(!text.line_rects(hit.clone()).is_empty());
        let selection = TextSelection::new(point(page, hit.start), point(page, hit.end - 1));
        assert_eq!(selection.copy(renderer).unwrap(), query);
    }

    #[test]
    fn drag_selects_the_whole_paragraph_in_a_narrow_gutter_layout() {
        // The aligned middle lines have a 15 pt gutter, reduced to 12 pt
        // by the left line's trailing space. The merge threshold is 14.4 pt.
        let mut renderer = fixture(
            "BT /F1 12 Tf 40 750 Td (Left first line) Tj\n\
             0 -16 Td (Left line two) Tj\n\
             0 -16 Td (Left column of text ) Tj\n\
             0 -16 Td (Left line four) Tj\n\
             0 -16 Td (Left last line.) Tj\n\
             1 0 0 1 153 750 Tm (Earlier text) Tj\n\
             0 -16 Td (Start here) Tj\n\
             0 -16 Td (the body of the paragraph) Tj\n\
             0 -16 Td (and finish here.) Tj ET",
            &[],
        );
        let text = renderer.render(text_request(0)).text.unwrap();
        let anchor = text.nearest(155., 62.).unwrap();
        let head = text.nearest(233., 94.).unwrap();
        assert_eq!(text.glyphs[anchor].text, "S");
        assert_eq!(text.glyphs[head].text, ".");
        let selection = TextSelection::click(0, anchor, 1, &text).extend(point(0, head));
        let expected = "Start here\nthe body of the paragraph\nand finish here.";
        let glyphs = selection.glyphs(0, &text);
        assert_eq!(text.text_of(glyphs.clone()), expected);
        assert_eq!(selection.copy(&mut renderer).unwrap(), expected);
        assert_eq!(
            text.find("Start here the body of the paragraph and finish here."),
            vec![glyphs]
        );
    }

    #[test]
    fn drag_keeps_body_lines_apart_when_the_gutter_narrows() {
        // The middle line fills the left column. Its text ends 8.6 pt
        // from the right column, within the 14.4 pt segment merge distance.
        let mut renderer = fixture(
            "BT /F1 12 Tf 40 750 Td (First line in the left column) Tj\n\
             0 -16 Td (The middle line goes farther across) Tj\n\
             0 -16 Td (Last line in the left column) Tj\n\
             1 0 0 1 236 750 Tm (An independent right column starts) Tj\n\
             0 -16 Td (This line stays in the other column) Tj\n\
             0 -16 Td (It continues on this final line) Tj ET",
            &[],
        );
        let expected = "First line in the left column\nThe middle line goes farther across\nLast line in the left column";
        let text = renderer.render(text_request(0)).text.unwrap();
        let [first] = text
            .find("First line in the left column")
            .try_into()
            .unwrap();
        let [last] = text
            .find("Last line in the left column")
            .try_into()
            .unwrap();
        let first: Range<usize> = first;
        let last: Range<usize> = last;
        let [x0, y0, _, y1] = text.glyphs[first.start].rect;
        let start = text.nearest(x0 - 0.01, y0.midpoint(y1)).unwrap();
        let [_, y0, x1, y1] = text.glyphs[last.end - 1].rect;
        let end = text.nearest(x1 + 0.01, y0.midpoint(y1)).unwrap();
        for (start, end) in [(start, end), (end, start)] {
            let selection = TextSelection::click(0, start, 1, &text).extend(point(0, end));
            assert_eq!(selection.copy(&mut renderer).unwrap(), expected);
        }
        assert_find_and_copy(&mut renderer, 0, expected);
    }

    #[test]
    fn drag_keeps_a_short_column_end_out_of_an_adjacent_prose_line() {
        // The middle line starts with a one-em paragraph indent.
        let mut renderer = fixture(
            "BT /F1 12 Tf 40 750 Td (First line in the left column) Tj\n\
             12 -16 Td (The middle line goes farther across) Tj\n\
             1 0 0 1 248 734 Tm (Last words.) Tj\n\
             1 0 0 1 40 718 Tm (Last line in the left column) Tj\n\
             1 0 0 1 248 750 Tm (An independent right column starts) Tj\n\
             0 -32 Td (It continues in another paragraph) Tj ET",
            &[],
        );
        let text = renderer.render(text_request(0)).text.unwrap();
        let anchor = text.nearest(40., 46.).unwrap();
        let head = text.nearest(178., 78.).unwrap();
        let selected = TextSelection::new(point(0, anchor), point(0, head));
        assert_eq!(
            selected.copy(&mut renderer).unwrap(),
            "First line in the left column\nThe middle line goes farther across\nLast line in the left column"
        );
    }

    #[test]
    fn drag_keeps_padded_sidebar_numbers_out_of_body_text() {
        let mut renderer = fixture(
            "BT /F1 12 Tf 120 700 Td (12              ) Tj\n\
             0 -16 Td (13) Tj\n\
             1 0 0 1 250 716 Tm (Start of this paragraph) Tj\n\
             0 -16 Td (a longer line in the same column) Tj\n\
             0 -16 Td (the paragraph continues below) Tj\n\
             0 -16 Td (and this is where it ends.) Tj ET",
            &[],
        );
        let text = renderer.render(text_request(0)).text.unwrap();
        let [first] = text.find("Start of this paragraph").try_into().unwrap();
        let [last] = text.find("and this is where it ends.").try_into().unwrap();
        let hit = |index: usize| {
            let [x0, y0, x1, y1] = text.glyphs[index].rect;
            text.nearest(x0.midpoint(x1), y0.midpoint(y1)).unwrap()
        };
        let first: Range<usize> = first;
        let last: Range<usize> = last;
        let anchor = hit(first.start);
        let head = hit(last.end - 1);
        let expected = "Start of this paragraph\na longer line in the same column\n\
                        the paragraph continues below\nand this is where it ends.";
        for (start, end) in [(anchor, head), (head, anchor)] {
            let selection = TextSelection::click(0, start, 1, &text).extend(point(0, end));
            assert_eq!(text.text_of(selection.glyphs(0, &text)), expected);
            assert_eq!(selection.copy(&mut renderer).unwrap(), expected);
        }
        assert!(text.plain_text().contains("12"));
        assert!(text.plain_text().contains("13"));
    }

    #[test]
    fn padded_table_rows_keep_their_long_values() {
        let mut renderer = fixture(
            "BT /F1 12 Tf 120 700 Td (12              ) Tj\n\
             0 -16 Td (13              ) Tj\n\
             1 0 0 1 250 700 Tm (Description of the first item) Tj\n\
             0 -16 Td (Description of the second item) Tj ET",
            &[],
        );
        let text = renderer.render(text_request(0)).text.unwrap();
        for (number, description) in [
            ("12", "Description of the first item"),
            ("13", "Description of the second item"),
        ] {
            let [hit] = text.find(description).try_into().unwrap();
            let hit: Range<usize> = hit;
            let (first, last) = text.line_at(hit.start).unwrap();
            assert_eq!(text.glyphs[first].text, "1");
            let expected = format!("{number}              {description}");
            let selection = TextSelection::click(0, last, 3, &text);
            assert_eq!(selection.copy(&mut renderer).unwrap(), expected);
        }
    }

    #[test]
    fn a_raised_symbol_stays_with_its_formula_below_the_prose() {
        let mut renderer = fixture(
            "BT /F1 10 Tf 40 170 Td (A computation remains intact in this sentence.) Tj\n\
             1 0 0 1 40 160 Tm (x + ) Tj\n\
             1 0 0 1 70 160 Tm (operand) Tj\n\
             1 0 0 1 58 166 Tm (R) Tj ET",
            &[],
        );
        let prose = "A computation remains intact in this sentence.";
        let text = renderer.render(text_request(0)).text.unwrap();
        let first = text.nearest(40., 624.).unwrap();
        let selection = TextSelection::click(0, first, 3, &text);
        assert_eq!(selection.copy(&mut renderer).unwrap(), prose);
        assert_find_and_copy(&mut renderer, 0, "x + R operand");
    }

    #[test]
    fn drag_past_a_vertical_label_stops_before_the_tick_text() {
        let mut renderer = fixture(
            "BT /F1 12 Tf 0 1 -1 0 55 610 Tm (Axis Label) Tj\n\
             1 0 0 1 61.5 660 Tm (35) Tj ET",
            &[],
        );
        let text = renderer.render(text_request(0)).text.unwrap();
        let [label] = text.find("Axis Label").try_into().unwrap();
        let label: Range<usize> = label;
        let [x0, _, x1, y1] = text.glyphs[label.start].rect;
        let start = text.nearest(x0.midpoint(x1), y1 + 0.01).unwrap();
        let [x0, y0, x1, _] = text.glyphs[label.end - 1].rect;
        let end = text.nearest(x0.midpoint(x1), y0 - 0.01).unwrap();
        for (start, end) in [(start, end), (end, start)] {
            let selection = TextSelection::click(0, start, 1, &text).extend(point(0, end));
            assert_eq!(selection.copy(&mut renderer).unwrap(), "Axis Label");
        }
    }

    #[test]
    fn body_drag_does_not_pick_up_the_other_end_of_the_header() {
        let mut renderer = fixture(
            "BT /F1 12 Tf 40 750 Td (Journal date) Tj\n\
             /F1 18 Tf 1 0 0 1 271 750 Tm (EN) Tj\n\
             /F1 12 Tf 1 0 0 1 70 722 Tm (A long opening line of the main body) Tj\n\
             0 -16 Td (Its first paragraph ends here.) Tj\n\
             0 -44 Td (Another paragraph begins after the gap.) Tj ET",
            &[],
        );
        let expected = "A long opening line of the main body\nIts first paragraph ends here.\nAnother paragraph begins after the gap.";
        let text = renderer.render(text_request(0)).text.unwrap();
        let start = text.nearest(70., 75.).unwrap();
        let end = text.nearest(282., 135.).unwrap();
        let selection = TextSelection::click(0, start, 1, &text).extend(point(0, end));
        assert_eq!(selection.copy(&mut renderer).unwrap(), expected);
        assert!(text.plain_text().starts_with("Journal date\nEN\n"));
    }

    #[test]
    fn body_drag_after_a_short_opening_line_excludes_the_running_header() {
        let mut renderer = fixture(
            "BT /F1 12 Tf 40 750 Td (Journal date) Tj\n\
             /F1 20 Tf 1 0 0 1 535 752 Tm (EN) Tj\n\
             /F1 12 Tf 1 0 0 1 70 722 Tm (An opening line leading into the first paragraph) Tj\n\
             1 0 0 1 84 690 Tm (The main paragraph begins here.) Tj\n\
             0 -16 Td (It continues on this line.) Tj\n\
             1 0 0 1 250 630 Tm (Next article) Tj ET",
            &[],
        );
        let text = renderer.render(text_request(0)).text.unwrap();
        let start = text.nearest(84., 106.).unwrap();
        let end = text.nearest(310., 166.).unwrap();
        let selection = TextSelection::new(point(0, start), point(0, end));
        assert_eq!(
            selection.copy(&mut renderer).unwrap(),
            "The main paragraph begins here.\nIt continues on this line.\nNext article"
        );
        assert!(text.plain_text().starts_with("Journal date\nEN\n"));
    }

    #[test]
    fn drag_from_the_raised_accent_includes_its_base() {
        let mut renderer = fixture(
            "BT /F1 12 Tf 40 750 Td (A) Tj\n\
             1 0 0 1 41 753 Tm (B) Tj\n\
             1 0 0 1 50 750 Tm (C) Tj ET",
            &[("41", "03B8"), ("42", "02C6")],
        );
        let text = renderer.render(text_request(0)).text.unwrap();
        let mark = text.glyphs.iter().find(|g| g.text == "ˆ").unwrap();
        let accent = text
            .nearest(mark.rect[0].midpoint(mark.rect[2]), mark.rect[1] + 0.1)
            .unwrap();
        let last = text.nearest(52., 46.).unwrap();
        for (start, end) in [(accent, last), (last, accent)] {
            let selection = TextSelection::click(0, start, 1, &text).extend(point(0, end));
            assert_eq!(selection.copy(&mut renderer).unwrap(), "θˆC");
        }
        let base = text.nearest(42., 51.).unwrap();
        let selection = TextSelection::click(0, base, 1, &text);
        assert_eq!(selection.copy(&mut renderer).unwrap(), "θˆ");
        let exact = TextSelection::new(point(0, base), point(0, base));
        assert_eq!(exact.copy(&mut renderer).unwrap(), "θ");
    }

    #[test]
    fn fill_stroke_text_is_collected_once_and_actual_text_keeps_its_replacement() {
        let mut renderer = fixture(
            "BT /F1 14 Tf 30 750 Td (A ) Tj 2 Tr [ (separate) 0 ( heading) ] TJ\n\
             0 -30 Td 6 Tr /Span << /ActualText (Logical replacement) >> BDC\n\
             (Painted text) Tj EMC ET",
            &[],
        );
        assert_find_and_copy(&mut renderer, 0, "A separate heading");
        assert_find_and_copy(&mut renderer, 0, "Logical replacement");
        let text = renderer.render(text_request(0)).text.unwrap();
        assert_eq!(text.plain_text(), "A separate heading\nLogical replacement");
        assert!(text.find("Painted text").is_empty());
    }

    #[test]
    fn overlapping_distinct_glyphs_keep_both_to_unicode_values() {
        let mut renderer = fixture(
            "BT /F1 20 Tf 1 0 0 1 90 752.76 Tm (B) Tj 1 0 0 1 91.32 750 Tm (A) Tj ET",
            &[("41", "0627"), ("42", "0627")],
        );
        assert_find_and_copy(&mut renderer, 0, "اا");
        assert_eq!(
            TextSelection::all(1).unwrap().copy(&mut renderer).unwrap(),
            "اا"
        );
    }

    #[test]
    fn a_letter_doubled_in_another_font_is_read_once() {
        let mut renderer = fixture(
            "BT /F1 12 Tf 40 700 Td (l) Tj /F2 12 Tf 0.3 0 Td (l) Tj ET",
            &[],
        );
        let text = renderer.render(text_request(0)).text.unwrap();
        assert_eq!(text.plain_text().trim(), "l");
    }

    #[test]
    fn individually_positioned_cjk_reads_down_each_column() {
        // Draw the left column first to check that geometry sets the column order.
        let mut renderer = fixture(
            "BT /F1 12 Tf 150 750 Td (D) Tj 0 -12 Td (E) Tj 0 -12 Td (F) Tj\n\
             1 0 0 1 175 750 Tm (A) Tj 0 -12 Td (B) Tj 0 -12 Td (C) Tj ET",
            &[
                ("41", "65E5"),
                ("42", "672C"),
                ("43", "8A9E"),
                ("44", "6587"),
                ("45", "7AE0"),
                ("46", "6848"),
            ],
        );
        assert_find_and_copy(&mut renderer, 0, "日本語");
        assert_eq!(
            TextSelection::all(1).unwrap().copy(&mut renderer).unwrap(),
            "日本語\n文章案"
        );
        let text = renderer.render(text_request(0)).text.unwrap();
        assert!(text.glyphs.iter().all(|glyph| glyph.direction == [0., 1.]));
    }

    #[test]
    fn mixed_direction_copy_keeps_body_lines_between_header_and_footer() {
        let mut renderer = fixture(
            "BT /F1 14 Tf 1 0 0 1 42 100 Tm (Footer) Tj\n\
             1 0 0 1 42 550 Tm (DCBA) Tj\n\
             1 0 0 1 42 750 Tm (Header) Tj\n\
             1 0 0 1 42 572 Tm (123 DCBA) Tj\n\
             1 0 0 1 210 572 Tm ( ) Tj ET",
            &[
                ("41", "05E9"),
                ("42", "05DC"),
                ("43", "05D5"),
                ("44", "05DD"),
            ],
        );
        assert_find_and_copy(&mut renderer, 0, "שלום 123");
        assert_eq!(
            TextSelection::all(1).unwrap().copy(&mut renderer).unwrap(),
            "Header\nשלום 123\nשלום\nFooter"
        );
    }

    #[test]
    #[ignore = "set PDF_FIDELITY_CORPUS to the checksum-verified corpus directory"]
    fn legal_pdf_reproducers_find_and_copy_expected_text() {
        let corpus = PathBuf::from(std::env::var_os("PDF_FIDELITY_CORPUS").unwrap());
        for (file, page, phrase) in [
            (
                "chinese.pdf",
                0,
                "《保護關鍵基礎設施(電腦系統)條例草案》委員會報告",
            ),
            (
                "chinese.pdf",
                30,
                "曾向法案委員會表達意見的團體及個別人士的名單",
            ),
            ("arabic-index.pdf", 0, "ثانياا"),
            (
                "hebrew-knesset.pdf",
                0,
                "בתוקף סמכותי לפי סעיפים 7(א), 11(4), 13, 20, 26",
            ),
            ("japanese.pdf", 3, "（子の監護費用の先取特権）"),
        ] {
            let bytes = Arc::new(std::fs::read(corpus.join(file)).unwrap());
            let mut session = Session::new();
            session.set_javascript(false);
            let id = session.open(file, None, bytes, None).unwrap();
            let display = session.get(id).unwrap().display.clone();
            let mut renderer = PageRenderer::new(display, session.render_config(id).unwrap());
            assert_find_and_copy(&mut renderer, page, phrase);
            if file == "hebrew-knesset.pdf" {
                let text = renderer
                    .render(text_request(page))
                    .text
                    .unwrap()
                    .plain_text();
                assert!(text.find(phrase).unwrap() < text.find("המסוכנים [נוסח חדש]").unwrap());
            }
        }
    }

    #[test]
    fn reversed_selection_spans_pages_in_reading_order() {
        let selection = TextSelection::new(point(3, 0), point(1, 1));
        let text = PageText {
            glyphs: ['A', 'B', 'C']
                .iter()
                .map(|ch| TextGlyph {
                    text: ch.to_string(),
                    rect: [0.; 4],
                    quad: [[0.; 2]; 4],
                    direction: [1., 0.],
                })
                .collect(),
            line_of: vec![0, 0, 1],
            space_before: vec![false, true, false],
            truncated: false,
        };
        assert_eq!(text.text_of(selection.glyphs(0, &text)), "");
        assert_eq!(text.text_of(selection.glyphs(1, &text)), "B\nC");
        assert_eq!(text.text_of(selection.glyphs(2, &text)), "A B\nC");
        assert_eq!(text.text_of(selection.glyphs(3, &text)), "A");
        assert_eq!(text.text_of(selection.glyphs(4, &text)), "");
        assert_eq!(TextSelection::click(0, 1, 3, &text).glyphs(0, &text), 0..2);
    }
}
