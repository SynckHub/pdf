//! Exercise the same PdfCraft edits, save validation and save checkpoints as the Reader.
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    sync::Arc,
};

use pdfcraft_engine::{
    DocId, Document, Edit, FieldValue, FormField, FormFieldKind, HeaderFooter, ImageEdit, Markup,
    NewAnnotation, NoteIcon, Session, Shape, Style, field_flags,
};
use pdfcraft_render::{PageRenderer, RenderRequest, RequestKind};

const EDITS: [&str; 9] = [
    "rotate",
    "reorder",
    "delete",
    "comment",
    "highlight",
    "form",
    "text",
    "redact",
    "bates",
];
const LEGAL_EDITS: [&str; 6] = [
    "text",
    "ocr-text",
    "image",
    "form-text",
    "form-toggle",
    "form-choice",
];

fn open(bytes: Arc<Vec<u8>>) -> Result<(Session, DocId), pdfcraft_render::OpenError> {
    let mut session = Session::new().with_clock(|| 1_700_000_000);
    session.set_javascript(false);
    let id = session.open("fixture.pdf", None, bytes, None)?;
    Ok((session, id))
}

fn renderer(session: &Session, id: DocId) -> PageRenderer {
    PageRenderer::new(
        session.get(id).unwrap().display.clone(),
        session.render_config(id).unwrap(),
    )
}

fn pixels(renderer: &mut PageRenderer, page: usize) -> Result<u64, String> {
    let rendered = renderer.render(RenderRequest {
        page,
        scale: 0.5,
        ..Default::default()
    });
    if let Some(error) = rendered.error {
        return Err(error);
    }
    let mut hash = DefaultHasher::new();
    (rendered.width, rendered.height).hash(&mut hash);
    rendered.rgba.as_ref().hash(&mut hash);
    Ok(hash.finish())
}

fn annotation(page: usize, shape: Shape, contents: &str) -> Edit {
    Edit::AddAnnotation(NewAnnotation {
        page,
        style: Style::default_for(&shape),
        shape,
        contents: contents.into(),
        author: "Reader test".into(),
    })
}

struct Case {
    edit: Edit,
    untouched: Vec<(usize, usize)>,
}

fn next_form_value(field: &FormField, visible_choice: bool) -> Option<FieldValue> {
    if field.read_only() || !field.widgets.iter().any(|w| !w.hidden && !w.read_only) {
        return None;
    }
    match field.kind {
        FormFieldKind::Text if !field.has(field_flags::PASSWORD) && field.max_len != Some(0) => {
            let value = if field.value.first().is_some_and(|s| s == "X") {
                "Y"
            } else {
                "X"
            };
            Some(FieldValue::Text(value.into()))
        }
        FormFieldKind::CheckBox if !field.value.is_empty() => Some(FieldValue::Check(false)),
        FormFieldKind::CheckBox | FormFieldKind::Radio => field
            .widgets
            .iter()
            .enumerate()
            .find(|(i, w)| {
                !w.hidden && !w.read_only && field.export_of(*i).is_some() && w.state != w.on_state
            })
            .map(|(i, _)| FieldValue::Widget(i)),
        FormFieldKind::Combo | FormFieldKind::List => field
            .options
            .iter()
            .enumerate()
            .position(|(i, (_, label))| {
                !field.selected.contains(&i) && (!visible_choice || !label.trim().is_empty())
            })
            .map(|i| FieldValue::ChoiceIndices(vec![i])),
        _ => None,
    }
}

fn form_pages(doc: &Document, field: &FormField) -> Vec<usize> {
    let mut pages: Vec<_> = field
        .widgets
        .iter()
        .filter_map(|widget| widget.page)
        .collect();
    // ISO 32000-1 §12.5.2 gives each widget dictionary one page. For damaged PDFs
    // that share it, the same appearance is drawn wherever /Annots references it.
    let cos = pdfcraft_cos::Document::open(doc.bytes.clone()).expect("open form graph");
    for (index, page) in pdfcraft_model::pages(&cos).iter().enumerate() {
        let Some(annots) = page.dict.get(b"Annots").map(|list| cos.resolve(list)) else {
            continue;
        };
        if annots.as_array().is_some_and(|list| {
            list.iter().any(|annot| {
                annot.as_ref().is_some_and(|reference| {
                    field.widgets.iter().any(|widget| widget.obj == reference)
                })
            })
        }) {
            pages.push(index);
        }
    }
    pages
}

fn case(name: &str, doc: &Document, renderer: &mut PageRenderer) -> Option<Case> {
    let pages = &doc.info.pages;
    let first = pages.first()?;
    let count = pages.len();
    let mut untouched: Vec<_> = (1..count).map(|p| (p, p)).collect();
    let pages = || vec![0];
    let quad = first.view_rect_to_quad([0., 0., first.width / 2., first.height / 2.]);
    let edit = match name {
        "rotate" if doc.allows_assembly() => Edit::RotatePages {
            pages: pages(),
            degrees: 90,
        },
        "reorder" if doc.allows_assembly() && count > 1 => {
            untouched = [(0, 1), (1, 0)]
                .into_iter()
                .chain((2..count).map(|p| (p, p)))
                .collect();
            Edit::MovePages {
                pages: pages(),
                to: 1,
            }
        }
        "delete" if doc.allows_assembly() && count > 1 => {
            untouched = (1..count).map(|p| (p, p - 1)).collect();
            Edit::DeletePages { pages: pages() }
        }
        "comment" if doc.allows_annotation() => annotation(
            0,
            Shape::Note {
                at: first
                    .view_to_user_f64(f64::from(first.width) / 2., f64::from(first.height) / 2.),
                icon: NoteIcon::Note,
            },
            "Round-trip comment",
        ),
        "highlight" if doc.allows_annotation() => {
            let (page, quad) = (0..count).find_map(|page| {
                let text = renderer
                    .render(RenderRequest {
                        page,
                        kind: RequestKind::Text,
                        scale: 1.,
                        ..Default::default()
                    })
                    .text?;
                let glyph = text.glyphs.iter().position(|g| !g.text.trim().is_empty())?;
                let rect = text.glyph_rects(&[glyph]).into_iter().next()?;
                Some((page, doc.info.pages[page].view_rect_to_quad(rect)))
            })?;
            untouched = (0..count).filter(|&p| p != page).map(|p| (p, p)).collect();
            annotation(
                page,
                Shape::TextMarkup {
                    kind: Markup::Highlight,
                    quads: vec![quad],
                },
                "",
            )
        }
        "form"
        | "form-text"
        | "form-text-plain"
        | "form-toggle"
        | "form-choice"
        | "form-choice-visible"
            if doc.allows_form_filling() =>
        {
            let (field, value) = doc
                .form
                .iter()
                .filter(|field| match name {
                    "form-text" => field.kind == FormFieldKind::Text,
                    "form-text-plain" => {
                        field.kind == FormFieldKind::Text && field.actions.is_empty()
                    }
                    "form-toggle" => {
                        matches!(field.kind, FormFieldKind::CheckBox | FormFieldKind::Radio)
                    }
                    "form-choice" | "form-choice-visible" => {
                        matches!(field.kind, FormFieldKind::Combo | FormFieldKind::List)
                    }
                    _ => true,
                })
                .find_map(|field| {
                    Some((
                        field,
                        next_form_value(field, name == "form-choice-visible")?,
                    ))
                })?;
            let affected = form_pages(doc, field);
            untouched = (0..count)
                .filter(|p| !affected.contains(p))
                .map(|p| (p, p))
                .collect();
            Edit::SetFieldValue {
                name: field.name.clone(),
                value,
            }
        }
        "text" | "ocr-text" if doc.allows_modification() => {
            let (page, block) = (0..count).find_map(|page| {
                doc.text_blocks(page)
                    .iter()
                    .position(|b| b.invisible == (name == "ocr-text") && !b.editor_text.is_empty())
                    .map(|block| (page, block))
            })?;
            untouched = (0..count).filter(|&p| p != page).map(|p| (p, p)).collect();
            Edit::EditTextBlock {
                page,
                block,
                text: "The new words".into(),
                style: Default::default(),
            }
        }
        "image" if doc.allows_modification() => {
            let (page, index) = (0..count).find_map(|page| {
                doc.page_images(page)
                    .iter()
                    .position(|image| !image.is_form && image.visible_rect.is_some())
                    .map(|index| (page, index))
            })?;
            untouched = (0..count).filter(|&p| p != page).map(|p| (p, p)).collect();
            Edit::EditPageImage {
                page,
                index,
                change: ImageEdit::Transform([1., 0., 0., 1., 12., 0.]),
            }
        }
        "redact"
            if doc.allows_modification()
                && doc.allows_annotation()
                && doc.redaction_marks() == 0 =>
        {
            annotation(
                0,
                Shape::Redact {
                    quads: vec![quad],
                    overlay: String::new(),
                    look: Default::default(),
                },
                "",
            )
        }
        "bates" if doc.allows_modification() => {
            untouched.clear();
            let mut settings = HeaderFooter {
                ..HeaderFooter::default()
            };
            settings.text[5] = "<<Bates Number#6#1#A112-#>>".into();
            Edit::AddHeaderFooter {
                pages: (0..count).collect(),
                settings,
                replace: false,
            }
        }
        _ => return None,
    };
    Some(Case { edit, untouched })
}

fn check_reopen(
    session: &Session,
    id: DocId,
    bytes: Arc<Vec<u8>>,
    untouched: &[(usize, usize)],
    original: &[Result<u64, String>],
) -> Result<(), String> {
    session
        .check_save(id, &bytes)
        .map_err(|e| format!("validate save: {e}"))?;
    let (fresh, reopened) = open(bytes).map_err(|e| format!("reopen: {e}"))?;
    let expected = session.get(id).unwrap().info.pages.len();
    if fresh.get(reopened).unwrap().info.pages.len() != expected {
        return Err(format!(
            "reopened with a different page count (expected {expected})"
        ));
    }
    let mut renderer = renderer(&fresh, reopened);
    for &(before, after) in untouched {
        if let Ok(expected) = &original[before]
            && pixels(&mut renderer, after).as_ref() != Ok(expected)
        {
            return Err(format!(
                "untouched page {} changed at position {}",
                before + 1,
                after + 1
            ));
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Incremental,
    Rewrite,
    Unavailable,
    Refused(String),
}

fn exercise(
    name: &str,
    input: Arc<Vec<u8>>,
    original: &[Result<u64, String>],
) -> Result<Outcome, String> {
    exercise_with_export(name, input, original, None)
}

fn exercise_with_export(
    name: &str,
    input: Arc<Vec<u8>>,
    original: &[Result<u64, String>],
    export: Option<&Path>,
) -> Result<Outcome, String> {
    let (mut session, id) = open(input.clone()).map_err(|e| e.to_string())?;
    let Some(Case { edit, untouched }) =
        case(name, session.get(id).unwrap(), &mut renderer(&session, id))
    else {
        return Ok(Outcome::Unavailable);
    };
    let doc = session.get(id).unwrap();
    let before = doc.bytes.clone();
    // Applied redactions and unsigned deleted pages must disappear from the
    // revision history. Signed files retain their signed byte range.
    let rewrite = name == "redact" || (name == "delete" && !doc.is_signed());
    let clean = session
        .save_bytes(id)
        .map_err(|e| format!("save before edit: {e}"))?;
    if let Err(e) = session.apply(id, edit) {
        let doc = session.get(id).unwrap();
        if doc.bytes != before || doc.undo_depth() != 0 || doc.dirty {
            return Err(format!("failed edit changed the session: {e}"));
        }
        return Ok(Outcome::Refused(e.to_string()));
    }
    let steps = if name == "redact" {
        let marked = session
            .save_bytes(id)
            .map_err(|e| format!("save redaction mark: {e}"))?;
        if clean.starts_with(&input) && !marked.starts_with(&input) {
            return Err("unapplied redaction mark lost the byte prefix".into());
        }
        check_reopen(&session, id, marked, &untouched, original)
            .map_err(|e| format!("redaction mark: {e}"))?;
        if let Err(e) = session.apply(id, Edit::ApplyRedactions { pages: None }) {
            session
                .undo(id)
                .map_err(|e| format!("undo redaction mark: {e}"))?;
            if session.get(id).unwrap().bytes != before {
                return Err("undo after refused redaction changed the working bytes".into());
            }
            return Ok(Outcome::Refused(e.to_string()));
        }
        2
    } else {
        1
    };
    let saved = session.save_bytes(id).map_err(|e| format!("save: {e}"))?;
    let incremental = saved.starts_with(&input);
    if rewrite && incremental {
        return Err("destructive edit left the original file in the save".into());
    }
    if !rewrite && clean.starts_with(&input) && !incremental {
        return Err("incremental save lost the byte prefix".into());
    }
    check_reopen(&session, id, saved.clone(), &untouched, original)?;
    if let Some(directory) = export {
        fs::write(directory.join(format!("{name}.pdf")), saved.as_slice())
            .map_err(|e| e.to_string())?;
        fs::write(
            directory.join(format!("{name}.json")),
            serde_json::to_string(&untouched).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    // Before the checkpoint Undo must restore the exact working bytes.
    for _ in 0..steps {
        session.undo(id).map_err(|e| format!("undo: {e}"))?;
    }
    if session.get(id).unwrap().bytes != before {
        return Err("undo failed to restore the original working bytes".into());
    }
    for _ in 0..steps {
        session.redo(id).map_err(|e| format!("redo: {e}"))?;
    }
    session
        .mark_saved(id, saved.clone(), None)
        .map_err(|e| format!("checkpoint: {e}"))?;
    // The edit remains undoable after save. The committed revision is the base
    // of a later incremental save, including when its edit is undone.
    for _ in 0..steps {
        session
            .undo(id)
            .map_err(|e| format!("undo after save: {e}"))?;
    }
    // Check every original page, including each page changed by the edit.
    let undone = session
        .save_bytes(id)
        .map_err(|e| format!("save after undo: {e}"))?;
    if incremental && !undone.starts_with(&saved) {
        return Err("save after undo lost the byte prefix of the committed revision".into());
    }
    let all: Vec<_> = (0..original.len()).map(|p| (p, p)).collect();
    check_reopen(&session, id, undone, &all, original).map_err(|e| format!("after undo: {e}"))?;
    for _ in 0..steps {
        session
            .redo(id)
            .map_err(|e| format!("redo after save: {e}"))?;
    }
    let again = session
        .save_bytes(id)
        .map_err(|e| format!("save again: {e}"))?;
    if incremental && !again.starts_with(&saved) {
        return Err("second save lost the byte prefix of the committed revision".into());
    }
    check_reopen(&session, id, again, &untouched, original)
        .map_err(|e| format!("after redo: {e}"))?;
    Ok(if incremental {
        Outcome::Incremental
    } else {
        Outcome::Rewrite
    })
}

fn baseline(bytes: Arc<Vec<u8>>) -> Result<Vec<Result<u64, String>>, pdfcraft_render::OpenError> {
    let (session, id) = open(bytes)?;
    let count = session.get(id).unwrap().info.pages.len();
    let mut renderer = renderer(&session, id);
    Ok((0..count).map(|page| pixels(&mut renderer, page)).collect())
}

#[test]
#[ignore = "run in an isolated process per local corpus member with a watchdog"]
fn edit_save_corpus() {
    corpus(&EDITS, None);
}

#[test]
#[ignore = "run in an isolated process per local legal PDF with a watchdog"]
fn legal_edit_save_corpus() {
    let export = env::var_os("PDF_EDIT_EXPORT");
    let export = export.as_deref().map(Path::new);
    if let Some(directory) = export {
        fs::create_dir_all(directory).unwrap();
    }
    let edits = if env::var_os("PDF_EDIT_WIDGET_DETAILS").is_some() {
        &["form-text-plain", "form-choice-visible"][..]
    } else {
        &LEGAL_EDITS
    };
    corpus(edits, export);
}

fn corpus(edits: &[&str], export: Option<&Path>) {
    let path = env::var_os("PDF_EDIT_FIXTURE").expect("PDF_EDIT_FIXTURE must name a local PDF");
    let bytes = Arc::new(fs::read(Path::new(&path)).unwrap());
    let original = match baseline(bytes.clone()) {
        Ok(original) => original,
        Err(error) => {
            println!("OPEN\t{error}");
            return;
        }
    };
    for (page, result) in original.iter().enumerate() {
        if let Err(error) = result {
            println!("RASTER\t{}\t{error}", page + 1);
        }
    }
    let mut failures = 0;
    for &name in edits {
        let outcome = exercise_with_export(name, bytes.clone(), &original, export);
        println!("EDIT\t{name}\t{outcome:?}");
        failures += usize::from(outcome.is_err());
    }
    assert_eq!(failures, 0, "edit/save invariants failed");
}

fn fixture(shared_annots: bool) -> (Vec<u8>, usize) {
    fixture_with_first_page(
        shared_annots,
        "BT /F1 20 Tf 40 310 Td (UNIQUE-REDACTION-TEXT) Tj ET",
    )
}

fn fixture_with_first_page(shared_annots: bool, first_page: &str) -> (Vec<u8>, usize) {
    use std::io::Write as _;
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = vec![0];
    let mut object = |body: &str| {
        let id = offsets.len();
        offsets.push(bytes.len());
        writeln!(bytes, "{id} 0 obj\n{body}\nendobj").unwrap();
    };
    object(
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [9 0 R] /DA (/F1 14 Tf 0 g) /DR << /Font << /F1 3 0 R >> >> >> >>",
    );
    object(
        "<< /Type /Pages /Count 2 /Kids [4 0 R 5 0 R] /MediaBox [0 0 300 400] /Resources << /Font << /F1 3 0 R >> >> >>",
    );
    object("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    if shared_annots {
        object("<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Annots 8 0 R >>");
        object("<< /Type /Page /Parent 2 0 R /Contents 7 0 R /Annots 8 0 R >>");
    } else {
        object("<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>");
        object("<< /Type /Page /Parent 2 0 R /Contents 7 0 R /Annots [9 0 R] >>");
    }
    for content in [
        first_page,
        "0 0 1 rg 40 50 80 40 re f BT /F1 20 Tf 40 310 Td (Untouched page) Tj ET",
    ] {
        object(&format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    object(if shared_annots { "[9 0 R]" } else { "null" });
    object(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Account) /V (Draft) /Rect [40 100 180 130] /P 5 0 R /F 4 >>",
    );
    let xref = bytes.len();
    writeln!(bytes, "xref\n0 {}\n0000000000 65535 f ", offsets.len()).unwrap();
    for offset in &offsets[1..] {
        writeln!(bytes, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        bytes,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        offsets.len()
    )
    .unwrap();
    (bytes, xref)
}

#[test]
fn longer_centered_heading_keeps_its_baseline_and_leaves_the_caption_clear() {
    let (bytes, _) = fixture_with_first_page(
        false,
        "BT /F1 12 Tf 126 310 Td (FORM C) Tj ET\nBT /F1 9 Tf 70 296 Td (Separate caption) Tj ET",
    );
    let bytes = Arc::new(bytes);
    let original = baseline(bytes.clone()).unwrap();
    let (mut session, id) = open(bytes.clone()).unwrap();
    let blocks = session.get(id).unwrap().text_blocks(0);
    let title = blocks
        .iter()
        .position(|b| b.editor_text == "FORM C")
        .unwrap();
    let centre = f64::midpoint(blocks[title].rect[0], blocks[title].rect[2]);
    let caption = blocks
        .iter()
        .find(|b| b.editor_text == "Separate caption")
        .unwrap()
        .rect;
    session
        .apply(
            id,
            Edit::EditTextBlock {
                page: 0,
                block: title,
                text: "The new words".into(),
                style: Default::default(),
            },
        )
        .unwrap();
    let edited = session.get(id).unwrap().bytes.clone();
    let saved = session.save_bytes(id).unwrap();
    assert!(saved.starts_with(&bytes));
    check_reopen(&session, id, saved.clone(), &[(1, 1)], &original).unwrap();
    let (reopened, id_after) = open(saved).unwrap();
    let lines = reopened.get(id_after).unwrap().text_lines(0);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].text, "The new words");
    let [left, bottom, right, _] = lines[0].rect;
    assert!((f64::midpoint(left, right) - centre).abs() < 0.1);
    assert!(bottom > caption[3]);
    assert_eq!(lines[1].text, "Separate caption");
    assert_eq!(lines[1].rect, caption);
    session.undo(id).unwrap();
    assert_eq!(session.get(id).unwrap().bytes, bytes);
    session.redo(id).unwrap();
    assert_eq!(session.get(id).unwrap().bytes, edited);
}

#[test]
fn edits_round_trip_on_a_two_page_form() {
    let (bytes, _) = fixture(false);
    let bytes = Arc::new(bytes);
    let original = baseline(bytes.clone()).unwrap();
    assert!(original.iter().all(Result::is_ok));
    for name in EDITS {
        let expected = if matches!(name, "delete" | "redact") {
            Outcome::Rewrite
        } else {
            Outcome::Incremental
        };
        assert_eq!(
            exercise(name, bytes.clone(), &original),
            Ok(expected),
            "{name}"
        );
    }
}

#[test]
fn damaged_cross_reference_can_be_edited_and_reopened() {
    let (bytes, xref) = fixture(false);
    // Keep the objects and trailer, but invalidate the byte offset of the catalog.
    let mut bad_entry = bytes.clone();
    let digits = b"xref\n0 10\n0000000000 65535 f \n".len();
    bad_entry[xref + digits..xref + digits + 10].copy_from_slice(b"9999999999");
    let mut missing_xref = bytes;
    missing_xref.truncate(xref);
    missing_xref.extend_from_slice(b"trailer\n<< /Size 10 /Root 1 0 R >>\n%%EOF\n");
    for (damage, bytes) in [("bad entry", bad_entry), ("missing xref", missing_xref)] {
        let bytes = Arc::new(bytes);
        let original = baseline(bytes.clone()).unwrap();
        assert!(original.iter().all(Result::is_ok));
        for name in EDITS {
            let outcome = exercise(name, bytes.clone(), &original);
            assert!(
                matches!(outcome, Ok(Outcome::Rewrite | Outcome::Incremental)),
                "{damage}, {name}: {outcome:?}"
            );
        }
    }
}

#[test]
fn truncated_file_without_a_page_tree_is_rejected() {
    let (mut bytes, _) = fixture(false);
    bytes.truncate(b"%PDF-1.7\n1 0 obj\n<<".len());
    assert!(matches!(
        open(Arc::new(bytes)),
        Err(pdfcraft_render::OpenError::Invalid(_))
    ));
}

#[test]
fn edits_do_not_leak_through_a_shared_annotations_array() {
    let (bytes, _) = fixture(true);
    let bytes = Arc::new(bytes);
    let original = baseline(bytes.clone()).unwrap();
    assert!(original.iter().all(Result::is_ok));
    for (name, expected) in [
        ("comment", Outcome::Incremental),
        ("highlight", Outcome::Incremental),
        ("redact", Outcome::Rewrite),
    ] {
        assert_eq!(
            exercise(name, bytes.clone(), &original),
            Ok(expected),
            "{name}"
        );
    }
}

#[test]
fn shared_widget_value_draws_on_each_referencing_page() {
    let (bytes, _) = fixture(true);
    let bytes = Arc::new(bytes);
    let original = baseline(bytes.clone()).unwrap();
    assert!(original.iter().all(Result::is_ok));
    let (mut session, id) = open(bytes.clone()).unwrap();
    let case = case(
        "form",
        session.get(id).unwrap(),
        &mut renderer(&session, id),
    )
    .unwrap();
    assert!(case.untouched.is_empty());
    session.apply(id, case.edit).unwrap();
    let saved = session.save_bytes(id).unwrap();
    let edited = baseline(saved).unwrap();
    for (before, after) in original.iter().zip(&edited) {
        assert!(after.is_ok());
        assert_ne!(before, after);
    }
    assert_eq!(exercise("form", bytes, &original), Ok(Outcome::Incremental));
}

#[test]
fn undo_save_preserves_the_original_direct_page_stream() {
    let (bytes, xref) = fixture(false);
    let content = "BT /F1 20 Tf 40 310 Td (Direct page stream) Tj ET";
    let body = std::str::from_utf8(&bytes[..xref]).unwrap().replacen(
        "/Contents 6 0 R",
        &format!(
            "/Contents << /Length {} >>\nstream\n{content}\nendstream\n",
            content.len()
        ),
        1,
    );
    let bytes =
        Arc::new(format!("{body}trailer\n<< /Size 10 /Root 1 0 R >>\n%%EOF\n").into_bytes());
    let mut raw = PageRenderer::new(bytes.clone(), Default::default());
    assert!(
        raw.filtered_text(0, Default::default())
            .unwrap()
            .plain_text()
            .contains("Direct page stream")
    );
    let raw_raster = pixels(&mut raw, 0).unwrap();
    let original = baseline(bytes.clone()).unwrap();
    assert!(original.iter().all(Result::is_ok));
    assert_eq!(original[0], Ok(raw_raster));
    // The repair moves the stored bytes: decoding could cut a long stream at the decoder's limit.
    let (session, id) = open(bytes.clone()).unwrap();
    let saved = session.save_bytes(id).unwrap();
    assert!(
        saved
            .windows(content.len())
            .any(|w| w == content.as_bytes())
    );
    for name in ["rotate", "comment", "highlight", "bates"] {
        assert_eq!(
            exercise(name, bytes.clone(), &original),
            Ok(Outcome::Rewrite),
            "{name}"
        );
    }
}

#[test]
fn a_repaired_page_does_not_keep_a_password_value_in_the_saved_file() {
    let content = "BT /F1 20 Tf 40 310 Td (Direct) Tj ET";
    let bytes = format!(
        "%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>\nendobj\n\
         2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
         3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Annots [5 0 R] \
         /Resources << /Font << /F1 4 0 R >> >> \
         /Contents << /Length {} >>\nstream\n{content}\nendstream\n>>\nendobj\n\
         4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n\
         5 0 obj\n<< /Type /Annot /Subtype /Widget /FT /Tx /T (pin) /Ff 8193 /V (typed) \
         /Rect [50 20 150 40] /P 3 0 R >>\nendobj\n\
         trailer\n<< /Size 6 /Root 1 0 R >>\n%%EOF\n",
        content.len()
    );
    let bytes = Arc::new(bytes.into_bytes());
    // Read the field back: the value may be stored compressed.
    let value = |bytes: Arc<Vec<u8>>| {
        let file = pdfcraft_cos::Document::open(bytes).unwrap();
        let page = pdfcraft_model::page_at(&file, 0).unwrap();
        let annots = file.resolve(page.dict.get(b"Annots").unwrap());
        let field = file.resolve(&annots.as_array().unwrap()[0]);
        field
            .as_dict()
            .unwrap()
            .get(b"V")
            .and_then(|v| v.as_string())
            .map(|v| v.to_text())
            .filter(|v| !v.is_empty())
    };
    assert_eq!(value(bytes.clone()).as_deref(), Some("typed"));
    let (session, id) = open(bytes).unwrap();
    // The open document keeps it, also in a read-only field.
    assert_eq!(session.get(id).unwrap().form[0].value, ["typed"]);
    assert_eq!(value(session.save_bytes(id).unwrap()), None);
}

#[test]
fn undo_restores_the_original_security_after_a_saved_rewrite() {
    let (bytes, _) = fixture(false);
    let (mut session, id) = open(Arc::new(bytes)).unwrap();
    session
        .apply(
            id,
            Edit::Protect(pdfcraft_engine::Protection {
                open_password: Some("example".into()),
                ..Default::default()
            }),
        )
        .unwrap();
    let protected = session.save_bytes(id).unwrap();
    let mut session = Session::new();
    session.set_javascript(false);
    let id = session
        .open("protected.pdf", None, protected, Some("example"))
        .unwrap();
    let original: Vec<_> = (0..2)
        .map(|p| pixels(&mut renderer(&session, id), p).unwrap())
        .collect();
    session.apply(id, Edit::RemoveProtection).unwrap();
    let unprotected = session.save_bytes(id).unwrap();
    session.check_save(id, &unprotected).unwrap();
    session.mark_saved(id, unprotected, None).unwrap();
    session.undo(id).unwrap();
    let restored = session.save_bytes(id).unwrap();
    session.check_save(id, &restored).unwrap();
    assert!(matches!(
        open(restored.clone()),
        Err(pdfcraft_render::OpenError::NeedsPassword)
    ));
    let id = session
        .open("restored.pdf", None, restored, Some("example"))
        .unwrap();
    let mut renderer = renderer(&session, id);
    assert_eq!(
        (0..2)
            .map(|p| pixels(&mut renderer, p).unwrap())
            .collect::<Vec<_>>(),
        original
    );
}

#[test]
fn undo_save_rebases_past_an_unreadable_xref_object() {
    let (bytes, xref) = fixture(false);
    let mut broken = bytes[..xref].to_vec();
    broken.extend_from_slice(b"10 0 obj\n<< /BadKey > malformed\nendobj\n");
    let new_xref = broken.len();
    let entries = std::str::from_utf8(&bytes[xref..])
        .unwrap()
        .split_once("trailer")
        .unwrap()
        .0;
    broken.extend_from_slice(entries.replacen("0 10\n", "0 11\n", 1).as_bytes());
    broken.extend_from_slice(format!(
        "{xref:010} 00000 n \ntrailer\n<< /Size 11 /Root 1 0 R /Custom 10 0 R >>\nstartxref\n{new_xref}\n%%EOF\n"
    ).as_bytes());
    let bytes = Arc::new(broken);
    let cos = pdfcraft_cos::Document::open(bytes.clone()).unwrap();
    let unreadable = cos.try_get(10);
    assert!(
        matches!(unreadable, Err(pdfcraft_cos::CosError::MissingObject(10))),
        "{unreadable:?}; {cos:?}"
    );
    let original = baseline(bytes.clone()).unwrap();
    assert!(original.iter().all(Result::is_ok));
    assert_eq!(
        exercise("rotate", bytes, &original),
        Ok(Outcome::Incremental)
    );
}
