use std::{fs, sync::Arc, time::Instant};

use gpui_kit::TestAppContext;
use pdfcraft_compare::Kind;
use pdfcraft_engine::{DocId, Edit, NewAnnotation, Session, Shape, Style};

use super::{
    Bytes, Cancellation, Ready, State, Tab, load,
    model::{self, Change, ChangeKind, Comparison, VisualSource},
    report_pdf, view,
};

const PATHS: [&str; 2] = ["Original.pdf", "Revised.pdf"];

fn pdf(pages: &[&str]) -> Bytes {
    let session = Session::new();
    if let [page] = pages {
        return session.create_from_text("Agreement", page).unwrap();
    }
    let parts: Vec<_> = pages
        .iter()
        .map(|page| {
            (
                "page.pdf".to_owned(),
                session.create_from_text("Agreement", page).unwrap(),
            )
        })
        .collect();
    session.combine(&parts).unwrap()
}

fn pair(old: Bytes, new: Bytes) -> (Session, [DocId; 2], Comparison) {
    load(
        &PATHS.map(Into::into),
        [Some((old, None)), Some((new, None))],
        &Cancellation::default(),
        None,
    )
    .unwrap()
}

fn locations(change: &Change) -> [Option<(usize, usize)>; 2] {
    change.sides.each_ref().map(|side| side.pages)
}

#[test]
fn repagination_preserves_equal_text_and_marks_the_words_that_changed() {
    let unchanged = "Indemnification applies to all third party claims.";
    let opening = "The parties shall preserve these records for audit.";
    let old = pdf(&[
        &format!("{opening} The liability cap is ten"),
        &format!("thousand euros. {unchanged}"),
    ]);
    let (_, _, same) = pair(
        old.clone(),
        pdf(&[
            opening,
            &format!("The liability cap is ten thousand euros. {unchanged}"),
        ]),
    );
    assert!(same.text.is_empty());

    let ready = Ready::new(pair(
        old,
        pdf(&[
            opening,
            &format!("The liability cap is twenty million euros. {unchanged}"),
        ]),
    ));
    let [change] = ready.shown.as_ref() else {
        panic!("one replacement expected")
    };
    assert_eq!(change.kind, ChangeKind::Text(Kind::Replaced));
    assert_eq!(locations(change), [Some((0, 1)), Some((1, 1))]);
    assert_eq!(change.sides[0].text, "ten thousand");
    assert_eq!(change.sides[1].text, "twenty million");
    assert_eq!(
        ready.marks[0].iter().map(Vec::len).collect::<Vec<_>>(),
        [1, 1]
    );
    assert_eq!(
        ready.marks[1].iter().map(Vec::len).collect::<Vec<_>>(),
        [0, 1]
    );
    let report = view::report(&PATHS.map(Into::into), &ready.shown);
    assert!(report.contains("Replacement · Page 1–2 → 2"), "{report}");
}

#[test]
fn compares_word_replacements_with_marks_in_both_versions() {
    let (_, _, result) = pair(
        pdf(&["Payment is due in June."]),
        pdf(&["Payment is due in July."]),
    );
    let [change] = result.text.as_slice() else {
        panic!("one replacement expected");
    };
    assert_eq!(change.kind, ChangeKind::Text(Kind::Replaced));
    assert_eq!(change.row, 0);
    assert_eq!(change.sides[0].text, "June.");
    assert_eq!(change.sides[1].text, "July.");
    for side in &change.sides {
        let [mark] = side.marks.as_slice() else {
            panic!("one mark expected");
        };
        let [left, top, right, bottom] = mark.rect;
        assert!(0. < left && left < right && right < 1.);
        assert!(0. < top && top < bottom && bottom < 1.);
    }
}

#[test]
fn moved_paragraphs_keep_the_engine_insertion_and_deletion() {
    let opening = "Introductory clause.";
    let moved = "Arbitration applies.";
    let anchor = "Neither party may assign this agreement without prior written consent.";
    let old = format!("{opening}\n\n{moved}\n\n{anchor}");
    let new = format!("{opening}\n\n{anchor}\n\n{moved}");
    let (_, _, result) = pair(pdf(&[&old]), pdf(&[&new]));
    let [first, second] = result.text.as_slice() else {
        panic!("two changes expected");
    };
    assert_eq!(first.kind, ChangeKind::Text(Kind::Deleted));
    assert_eq!(first.sides[0].text, moved);
    assert_eq!(second.kind, ChangeKind::Text(Kind::Inserted));
    assert_eq!(second.sides[1].text, moved);
}

#[test]
fn added_and_removed_pages_keep_the_surrounding_pages_aligned() {
    let shorter = pdf(&[
        "Terms and conditions.",
        "This page contains the signatures.",
    ]);
    let longer = pdf(&[
        "Terms and conditions.",
        "Schedule of fees.",
        "This page contains the signatures.",
    ]);
    let (_, _, added) = pair(shorter.clone(), longer.clone());
    assert_eq!(
        added.rows.as_ref(),
        &[[Some(0), Some(0)], [None, Some(1)], [Some(1), Some(2)]]
    );
    assert_eq!(added.text.len(), 1);
    assert_eq!(added.text[0].kind, ChangeKind::PageAdded);
    assert_eq!(added.text[0].row, 1);

    let (_, _, removed) = pair(longer, shorter);
    assert_eq!(
        removed.rows.as_ref(),
        &[[Some(0), Some(0)], [Some(1), None], [Some(2), Some(1)]]
    );
    assert_eq!(removed.text.len(), 1);
    assert_eq!(removed.text[0].kind, ChangeKind::PageRemoved);
    assert_eq!(removed.text[0].row, 1);
}

#[test]
fn identical_files_have_no_text_or_appearance_changes() {
    let bytes = pdf(&[
        "This contract starts on the date shown.",
        "End of contract.",
    ]);
    let (session, ids, result) = pair(bytes.clone(), Arc::new(bytes.to_vec()));
    assert_eq!(
        result.rows.as_ref(),
        &[[Some(0), Some(0)], [Some(1), Some(1)]]
    );
    assert!(result.text.is_empty());
    assert!(
        model::appearance(
            ids.map(|id| VisualSource::new(&session, id)),
            &result.rows,
            &Cancellation::default()
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn appearance_changes_are_reported_on_aligned_pages() {
    let bytes = pdf(&["Terms and conditions.", "Signature page."]);
    let mut session = Session::new();
    let id = session
        .open("contract.pdf", None, bytes.clone(), None)
        .unwrap();
    let shape = Shape::Rectangle {
        rect: [100., 500., 185., 610.],
    };
    session
        .apply(
            id,
            Edit::AddAnnotation(NewAnnotation {
                page: 1,
                style: Style::default_for(&shape),
                shape,
                contents: String::new(),
                author: "Fixture".into(),
            }),
        )
        .unwrap();
    let (session, ids, result) = pair(bytes, session.save_bytes(id).unwrap());
    assert!(result.text.is_empty());
    let changes = model::appearance(
        ids.map(|id| VisualSource::new(&session, id)),
        &result.rows,
        &Cancellation::default(),
    )
    .unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].kind, ChangeKind::Appearance);
    assert_eq!(changes[0].row, 1);
    assert_eq!(changes[0].sides[0].marks, changes[0].sides[1].marks);
}

#[test]
fn report_contains_changes_and_reopens_as_a_pdf() {
    let paths = ["Original.pdf".into(), "Revised.pdf".into()];
    let ready = Ready::new(pair(
        pdf(&["The fee is payable in June."]),
        pdf(&["The fee is payable in July.", "Annex."]),
    ));
    let report = view::report(&paths, &ready.shown);
    assert!(report.contains("June.") && report.contains("July."));
    assert!(report.contains("Page added"));
    let bytes = report_pdf(&report).unwrap();
    let mut session = Session::new();
    let id = session
        .open("report.pdf", None, Arc::new(bytes), None)
        .unwrap();
    assert!(
        session
            .get(id)
            .unwrap()
            .words()
            .iter()
            .any(|word| word.text == "July.")
    );
}

#[gpui_kit::test]
fn comparison_tab_navigation_leaves_source_documents_alone(cx: &mut TestAppContext) {
    let workspace = super::super::tests::open(cx);
    let window = cx.update(|cx| cx.windows()[0]);
    let directory = tempfile::tempdir().unwrap();
    let old = directory.path().join("Original.pdf");
    let new = directory.path().join("Revised.pdf");
    fs::write(&old, &*pdf(&["Rent is due in June.", "Signature page."])).unwrap();
    fs::write(
        &new,
        &*pdf(&["Rent is due in July.", "Schedule.", "Signature page."]),
    )
    .unwrap();

    let source = window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_path(old.clone(), cx);
                let source = workspace.active.unwrap();
                workspace.start_comparison(
                    source,
                    old.clone(),
                    workspace.compare_snapshot(source),
                    new.clone(),
                    window,
                    cx,
                );
                assert!(workspace.active.is_none());
                assert!(workspace.active_tab() == Some(Tab::Compare(0)));
                source
            })
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                assert_eq!(workspace.documents.len(), 1);
                workspace.compare_step(true, cx);
                workspace.compare_step(true, cx);
                let State::Ready(ready) = &workspace.compare.tabs[0].state else {
                    panic!("comparison should be ready")
                };
                assert_eq!(ready.selected, Some(1));
                workspace.compare_images(true, cx);
                let cancel = workspace.compare.tabs[0]
                    .job
                    .as_ref()
                    .unwrap()
                    .cancel
                    .clone();
                workspace.compare_images(false, cx);
                assert!(cancel.check().is_err());
                assert!(matches!(
                    workspace.compare.tabs[0].state,
                    State::Ready(ref ready) if matches!(ready.visual, super::Visual::Off)
                ));
                workspace.cycle(-1, window, cx);
                assert_eq!(workspace.active, Some(source));
                workspace.cycle(1, window, cx);
                assert!(workspace.active_tab() == Some(Tab::Compare(0)));
                workspace.close_comparison(0, window, cx);
                assert_eq!(workspace.active, Some(source));
                assert!(!workspace.session.get(source).unwrap().dirty);
                assert_eq!(
                    workspace.session.get(source).unwrap().bytes.as_slice(),
                    fs::read(&old).unwrap()
                );
                workspace.start_comparison(
                    source,
                    old.clone(),
                    workspace.compare_snapshot(source),
                    new.clone(),
                    window,
                    cx,
                );
                let cancel = workspace.compare.tabs[0]
                    .job
                    .as_ref()
                    .unwrap()
                    .cancel
                    .clone();
                workspace.close_comparison(1, window, cx);
                assert!(cancel.check().is_err());
                assert_eq!(workspace.active, Some(source));
            });
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(workspace.read(cx).compare.tabs.is_empty()));
}

#[cfg(target_os = "macos")]
mod scans;

#[test]
#[ignore = "release performance measurement"]
fn compare_300_page_pair() {
    let session = Session::new();
    let sources: Vec<_> = (1..=300)
        .map(|i| {
            let lines: String = (1..=42)
                .map(|line| {
                    format!(
                        "Section {i}.{line} covers payment, delivery and acceptance of services.\n"
                    )
                })
                .collect();
            (
                format!("Page {i}.pdf"),
                session.create_from_text("Agreement", &lines).unwrap(),
            )
        })
        .collect();
    let old = session.combine(&sources).unwrap();
    let mut sources = sources;
    for i in [3, 92, 178, 299] {
        let lines: String = (1..=42)
            .map(|line| {
                let topic = if line == 5 { "remittance" } else { "payment" };
                format!(
                    "Section {}.{line} covers {topic}, delivery and acceptance of services.\n",
                    i + 1
                )
            })
            .collect();
        sources[i].1 = session.create_from_text("Agreement", &lines).unwrap();
    }
    let new = session.combine(&sources).unwrap();
    for _ in 0..5 {
        let start = Instant::now();
        let (session, ids, result) = pair(old.clone(), new.clone());
        let text = start.elapsed();
        assert_eq!(result.rows.len(), 300);
        assert_eq!(result.text.len(), 4);
        let start = Instant::now();
        let visual = model::appearance(
            ids.map(|id| VisualSource::new(&session, id)),
            &result.rows,
            &Cancellation::default(),
        )
        .unwrap();
        assert_eq!(visual.len(), 4);
        eprintln!(
            "pages=300 changes=4 open_and_text_ms={:.2} appearance_ms={:.2}",
            text.as_secs_f64() * 1000.,
            start.elapsed().as_secs_f64() * 1000.
        );
    }
}
