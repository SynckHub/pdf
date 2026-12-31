use accesskit_consumer::Tree;
use gpui_kit::accesskit::{self, Action, NodeId, Point, TreeId, TreeUpdate};
use pdfcraft_engine::Session;
use pdfcraft_render::PageRenderer;

use super::*;

const FIXTURE: &[u8] = include_bytes!("../../../tests/fixtures/reader-accessibility.pdf");

fn tree(runs: &[Run], transform: Affine) -> Tree {
    let root = NodeId(0);
    let id = |index| NodeId(index as u64 + 1);
    let mut document = Node::new(Role::Document);
    document.set_label("Page 1");
    document.set_read_only();
    document.set_bounds(Rect::new(0., 0., 1000., 1000.));
    document.set_children((0..runs.len()).map(id).collect::<Vec<_>>());
    let mut nodes = vec![(root, document)];
    for (index, run) in runs.iter().enumerate() {
        let mut node = run.node.clone();
        node.set_transform(transform);
        if index > 0 && runs[index - 1].line == run.line {
            node.set_previous_on_line(id(index - 1));
        }
        if runs
            .get(index + 1)
            .is_some_and(|next| next.line == run.line)
        {
            node.set_next_on_line(id(index + 1));
        }
        nodes.push((id(index), node));
    }
    Tree::new(
        TreeUpdate {
            nodes,
            tree: Some(accesskit::Tree::new(root)),
            tree_id: TreeId::ROOT,
            focus: root,
        },
        true,
    )
}

#[test]
fn selectable_pdf_exposes_each_line_once_with_read_only_transformed_ranges() {
    let mut session = Session::new();
    let id = session
        .open("Reader.pdf", None, Arc::new(FIXTURE.to_vec()), None)
        .unwrap();
    let doc = session.get(id).unwrap();
    let mut renderer = PageRenderer::new(doc.display.clone(), session.render_config(id).unwrap());
    let text = renderer
        .render(crate::reader::text_request(0))
        .text
        .unwrap();
    let PageContent::Text(runs) = PageContent::from_text(&text) else {
        panic!("no accessible text for selectable page");
    };
    let expected = ["Reader page one.\n", "The second selectable line."];
    let size = [doc.info.pages[0].width, doc.info.pages[0].height];
    let [x0, y0, x1, y1] = text.glyphs[0].rect.map(f64::from);
    let first_glyph = Rect::new(x0, y0, x1, y1);
    for (scale, rotation) in [(1., Rotation::Upright), (2., Rotation::Right)] {
        let bounds = Rect::new(17., -32., 800., 670.);
        let transform = page_transform(bounds, size, scale, rotation);
        let tree = tree(&runs, transform);
        let page = tree.state().root();
        assert_eq!(page.label().as_deref(), Some("Page 1"));
        assert!(page.is_read_only() && page.supports_text_ranges());
        assert!(!page.data().supports_action(Action::SetValue));
        assert_eq!(page.document_range().text(), expected.concat());
        for (index, expected) in expected.iter().enumerate() {
            assert_eq!(page.line_range_from_index(index).unwrap().text(), *expected);
        }
        assert!(
            page.line_range_from_index(2)
                .is_none_or(|line| line.is_degenerate())
        );
        let mut line = page.line_range_from_index(0).unwrap();
        line.set_end(line.start().forward_to_character_end());
        let first_box = transform.transform_rect_bbox(first_glyph);
        let hit = page.text_position_at_point(Point::new(
            (first_box.x0 + first_box.x1) / 2.,
            (first_box.y0 + first_box.y1) / 2.,
        ));
        assert_eq!(hit.to_global_utf16_index(), 0);
        let [actual]: [Rect; 1] = line.bounding_boxes().try_into().unwrap();
        let reading_axis = match rotation {
            Rotation::Upright => TextDirection::LeftToRight,
            Rotation::Right => TextDirection::TopToBottom,
            _ => unreachable!(),
        };
        for (actual, expected) in interval(actual, reading_axis)
            .into_iter()
            .zip(interval(first_box, reading_axis))
        {
            assert!((actual - expected).abs() < 0.001);
        }
        // AccessKit uses the run's typographic cross-axis extent.
        assert!(actual.x0 <= first_box.x0 + 0.001 && actual.x1 >= first_box.x1 - 0.001);
        assert!(actual.y0 <= first_box.y0 + 0.001 && actual.y1 >= first_box.y1 - 0.001);
    }
    let blank = renderer
        .render(crate::reader::text_request(1))
        .text
        .unwrap();
    assert!(matches!(PageContent::from_text(&blank), PageContent::Empty));
    let far = renderer
        .render(crate::reader::text_request(6))
        .text
        .unwrap();
    assert_eq!(
        far.plain_text(),
        "Reader page seven.\nCache boundary reached."
    );
}

#[test]
fn preserves_combining_marks_ligatures_emoji_and_rtl_runs() {
    let glyph = |text: &str, x: f32| TextGlyph {
        text: text.into(),
        rect: [x, 1., x + 5., 8.],
        quad: [[0.; 2]; 4],
        direction: [1., 0.],
    };
    let page = PageText {
        glyphs: vec![
            glyph("e", 1.),
            glyph("\u{301}", 1.),
            glyph("fi", 7.),
            glyph("🙂", 13.),
            glyph("א", 30.),
            glyph("ב", 24.),
            glyph("z", 1.),
        ],
        line_of: vec![0, 0, 0, 0, 0, 0, 1],
        space_before: vec![false, false, true, true, true, false, false],
        truncated: false,
    };
    let runs = runs(&page);
    assert_eq!(runs.len(), 3);
    assert_eq!(runs[0].node.character_lengths(), &[3, 1, 1, 1, 1, 4, 1]);
    assert_eq!(runs[0].node.word_starts(), &[0, 2]);
    assert_eq!(
        runs[1].node.text_direction(),
        Some(TextDirection::RightToLeft)
    );
    assert_eq!(
        runs[1].node.character_positions(),
        Some([0., 6., 11.].as_slice())
    );
    let tree = tree(&runs, Affine::IDENTITY);
    let page = tree.state().root();
    assert_eq!(
        page.line_range_from_index(0).unwrap().text(),
        "e\u{301} fi 🙂 אב\n"
    );
    assert_eq!(page.line_range_from_index(1).unwrap().text(), "z");
}

#[test]
fn long_lines_keep_words_and_pathological_graphemes_keep_their_bytes() {
    let value = format!("{} e{}", "ab ".repeat(100), "\u{301}".repeat(200));
    let mut run = RunBuilder::new(TextDirection::LeftToRight);
    run.push(&value, Some(Rect::new(0., 0., 15., 10.)));
    let runs = run.finish(0);
    assert_eq!(runs.len(), 2);
    assert!(runs[1].node.word_starts().contains(&2));
    let tree = tree(&runs, Affine::IDENTITY);
    assert_eq!(
        tree.state().root().line_range_from_index(0).unwrap().text(),
        value
    );
}
