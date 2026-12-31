use std::{sync::Barrier, thread, time::Duration};

use image::{ExtendedColorType, ImageEncoder as _, codecs::png::PngEncoder};
use pdfcraft_engine::ImageResolution;
use pdfcraft_render::{PageRenderer, RenderRequest};

use super::*;

const REFLOW: usize = 34;
const INSERT: usize = 50;
const EXHIBIT_A: usize = 89;
const EXHIBIT_B: usize = 92;
const SCAN: usize = 180;

struct Agreements {
    documents: [Bytes; 2],
    rows: Vec<model::PagePair>,
    edited_words: [model::Rect; 2],
    shifted_word: model::Rect,
}

fn scan(text: &str, dx: usize, dy: usize) -> (Bytes, model::Rect) {
    let (page, _) = pdfcraft_create::from_text_escaped("Scan", text, (360., 220.), 18.).unwrap();
    let bytes = Arc::new(pdfcraft_cos::write_full(&page, &Default::default()).unwrap());
    let mut session = Session::new();
    let id = session
        .open("Scan source.pdf", None, bytes.clone(), None)
        .unwrap();
    let doc = session.get(id).unwrap();
    let info = &doc.info.pages[0];
    let [x0, y0, x1, y1] = doc.words().last().unwrap().rect.map(|coord| coord as f32);
    let [left, bottom] = info.user_to_view(x0, y0);
    let [right, top] = info.user_to_view(x1, y1);
    let image = PageRenderer::new(bytes, Default::default()).render(RenderRequest {
        scale: 3.,
        ..Default::default()
    });
    assert!(image.error.is_none());
    let stride = image.width as usize * 4;
    let mut shifted = vec![255; image.rgba.len()];
    let rows = image.rgba.chunks_exact(stride);
    for (from, to) in rows.zip(shifted.chunks_exact_mut(stride).skip(dy)) {
        to[dx * 4..].copy_from_slice(&from[..stride - dx * 4]);
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(
            &shifted,
            image.width,
            image.height,
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    let rect = [
        left / info.width + dx as f32 / image.width as f32,
        top / info.height + dy as f32 / image.height as f32,
        right / info.width + dx as f32 / image.width as f32,
        bottom / info.height + dy as f32 / image.height as f32,
    ];
    let scan = session
        .create_from_images_with_resolution(&[("scan.png".into(), png)], ImageResolution::Dpi(216.))
        .unwrap();
    (scan, rect)
}

fn agreements() -> Agreements {
    let opening = "Supplier shall preserve payment records and provide invoices upon request.";
    let closing = "Indemnification applies to all third party claims.";
    let exhibit_a = "Warehouse leases for the Denver distribution center.";
    let exhibit_b = "Detailed patent assignments for the optical sensors.";
    let scan_heading = "Supplier acceptance record.";
    let original_scans = [
        scan(scan_heading, 0, 0),
        scan("Payment is due in June.", 0, 0),
    ];
    let revised_scans = [
        scan(scan_heading, 63, 42),
        scan("Payment is due in July.", 0, 0),
    ];

    let session = Session::new();
    let original: Vec<_> = (0..300)
        .map(|page| {
            let bytes = match page {
                REFLOW => pdf(&[&format!("{opening} The liability cap is ten")]),
                i if i == REFLOW + 1 => pdf(&[&format!("thousand euros. {closing}")]),
                EXHIBIT_A => pdf(&[&format!("Exhibit 2\n{exhibit_a}")]),
                EXHIBIT_B => pdf(&[&format!("Exhibit 4\n{exhibit_b}")]),
                SCAN => original_scans[0].0.clone(),
                i if i == SCAN + 1 => original_scans[1].0.clone(),
                _ => pdf(&[&format!("Agreement clause {} applies.", page + 1)]),
            };
            (format!("Page {}.pdf", page + 1), bytes)
        })
        .collect();
    let old = session.combine(&original).unwrap();
    let mut revised: Vec<_> = original.into_iter().enumerate().collect();
    revised[REFLOW].1.1 = pdf(&[opening]);
    revised[REFLOW + 1].1.1 = pdf(&[&format!(
        "The liability cap is twenty million euros. {closing}"
    )]);
    revised[EXHIBIT_A].1.1 = pdf(&[&format!("Exhibit 3\n{exhibit_a}")]);
    revised[EXHIBIT_B].1.1 = pdf(&[&format!("Exhibit 2\n{exhibit_b}")]);
    revised[SCAN].1.1 = revised_scans[0].0.clone();
    revised[SCAN + 1].1.1 = revised_scans[1].0.clone();
    let moved = revised.remove(EXHIBIT_B);
    revised.insert(EXHIBIT_A, moved);
    let mut rows: Vec<_> = revised.iter().map(|(page, _)| Some(*page)).collect();
    rows.insert(INSERT, None);
    let rows = rows
        .into_iter()
        .enumerate()
        .map(|(page, original)| [original, Some(page)])
        .collect();
    let mut parts: Vec<_> = revised.into_iter().map(|(_, part)| part).collect();
    parts.insert(
        INSERT,
        (
            "Addendum.pdf".into(),
            pdf(&["New schedule of filing fees."]),
        ),
    );
    Agreements {
        documents: [old, session.combine(&parts).unwrap()],
        rows,
        edited_words: [original_scans[1].1, revised_scans[1].1],
        shifted_word: revised_scans[0].1,
    }
}

fn overlap(a: model::Rect, b: model::Rect) -> f32 {
    let width = (a[2].min(b[2]) - a[0].max(b[0])).max(0.);
    let height = (a[3].min(b[3]) - a[1].max(b[1])).max(0.);
    width * height / ((b[2] - b[0]) * (b[3] - b[1]))
}

fn cancellation_time<T: Send>(
    work: impl FnOnce(&Cancellation) -> Result<T, gpui_kit::SharedString> + Send,
) -> Duration {
    let cancel = Cancellation::default();
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            barrier.wait();
            work(&cancel)
        });
        barrier.wait();
        thread::sleep(Duration::from_millis(25));
        assert!(!worker.is_finished(), "the comparison must be in flight");
        let start = Instant::now();
        cancel.cancel();
        assert_eq!(
            worker.join().unwrap().err().unwrap(),
            crate::l10n::tr("compare-cancelled")
        );
        start.elapsed()
    })
}

#[test]
fn revised_300_page_agreements_align_scans_reordered_exhibits_and_reflow() {
    let Agreements {
        documents: [old, new],
        rows,
        edited_words,
        shifted_word,
    } = agreements();
    let benchmark = std::env::var_os("FOLIO_OCR_BENCH");
    #[cfg(target_os = "macos")]
    if benchmark.as_deref() == Some(std::ffi::OsStr::new("prewarm")) {
        let mut session = Session::new();
        let id = session.open("Scan.pdf", None, old.clone(), None).unwrap();
        let warm_up = crate::ocr::Scan::warm_up_job(&session, id, SCAN).unwrap();
        assert!(crate::ocr::Scan::warm_up_job(&session, id, SCAN + 1).is_none());
        let start = Instant::now();
        futures_lite::future::block_on(warm_up.warm_up()).unwrap();
        eprintln!(
            "background_warm_up_ms={:.2}",
            start.elapsed().as_secs_f64() * 1000.
        );
    }
    let start = Instant::now();
    let mut ready = Ready::new(pair(old.clone(), new.clone()));
    let text_time = start.elapsed();
    if benchmark.is_some() {
        for _ in 0..2 {
            let start = Instant::now();
            let repeated = Ready::new(pair(old.clone(), new.clone()));
            assert_eq!(repeated.rows, ready.rows);
            assert_eq!(repeated.shown.len(), ready.shown.len());
            eprintln!(
                "repeat_open_ocr_and_text_ms={:.2}",
                start.elapsed().as_secs_f64() * 1000.
            );
        }
    }
    assert_eq!(ready.rows.as_ref(), rows);
    let [reflow, added, moved, renumbered_b, renumbered_a, ocr] = ready.shown.as_ref() else {
        panic!("expected six changes, got {}", ready.shown.len());
    };
    assert_eq!(reflow.kind, ChangeKind::Text(Kind::Replaced));
    assert_eq!(locations(reflow), [Some((34, 35)), Some((35, 35))]);
    assert_eq!(reflow.sides[0].text, "ten thousand");
    assert_eq!(reflow.sides[1].text, "twenty million");
    assert_eq!(added.kind, ChangeKind::PageAdded);
    assert_eq!(locations(added), [None, Some((INSERT, INSERT))]);
    assert_eq!(moved.kind, ChangeKind::PageMoved);
    assert_eq!(
        locations(moved),
        [Some((EXHIBIT_B, EXHIBIT_B)), Some((90, 90))]
    );
    for (change, pages, numbers) in [
        (renumbered_b, [(92, 92), (90, 90)], ["4", "2"]),
        (renumbered_a, [(89, 89), (91, 91)], ["2", "3"]),
    ] {
        assert_eq!(change.kind, ChangeKind::Text(Kind::Replaced));
        assert_eq!(locations(change), pages.map(Some));
        assert_eq!(
            change.sides.each_ref().map(|side| side.text.as_str()),
            numbers
        );
    }
    assert_eq!(ocr.kind, ChangeKind::Text(Kind::Replaced));
    assert_eq!(locations(ocr), [Some((181, 181)), Some((182, 182))]);
    assert_eq!(
        ocr.sides.each_ref().map(|side| side.text.as_str()),
        ["June.", "July."]
    );
    for (side, expected) in ocr.sides.iter().zip(edited_words) {
        let [mark] = side.marks.as_slice() else {
            panic!("one mark expected")
        };
        assert_eq!(mark.row, 182);
        assert!(
            overlap(mark.rect, expected) > 0.5,
            "{mark:?} vs {expected:?}"
        );
        assert!(
            overlap(expected, mark.rect) > 0.5,
            "{mark:?} vs {expected:?}"
        );
    }
    for (id, expected) in ready.ids.into_iter().zip([&old, &new]) {
        let doc = ready.session.get(id).unwrap();
        assert!(!doc.dirty);
        assert_eq!(&doc.bytes, expected);
    }

    let visual_sources = || ready.ids.map(|id| VisualSource::new(&ready.session, id));
    let start = Instant::now();
    let visual =
        model::appearance(visual_sources(), &ready.rows, &Cancellation::default()).unwrap();
    let visual_time = start.elapsed();
    assert_eq!(
        visual.iter().map(|change| change.row).collect::<Vec<_>>(),
        [34, 35, 90, 91, 181, 182]
    );
    let shifted = &visual[4];
    assert_eq!(shifted.kind, ChangeKind::Appearance);
    assert_eq!(locations(shifted), [Some((180, 180)), Some((181, 181))]);
    assert!(
        shifted.sides[1]
            .marks
            .iter()
            .any(|mark| overlap(mark.rect, shifted_word) > 0.5)
    );

    let text_cancel_time = cancellation_time(|cancel| {
        load(
            &PATHS.map(Into::into),
            [Some((old.clone(), None)), Some((new.clone(), None))],
            cancel,
            None,
        )
        .map_err(|error| error.summary())
    });
    let sources = visual_sources();
    let visual_cancel_time =
        cancellation_time(|cancel| model::appearance(sources, &ready.rows, cancel));

    ready.set_visual(super::super::Visual::Ready {
        changes: visual.into_iter().map(Arc::new).collect(),
        visible: true,
    });
    let report = view::report(&PATHS.map(Into::into), &ready.shown);
    for expected in [
        "Replacement · Page 35–36 → 36",
        "Page added · Page — → 51",
        "Page moved · Page 93 → 91",
        "Appearance change · Page 181 → 182",
        "Replacement · Page 182 → 183\nOriginal\nJune.\nRevised\nJuly.",
    ] {
        assert!(report.contains(expected), "{expected}\n{report}");
    }
    let report = report_pdf(&report).unwrap();
    let mut session = Session::new();
    let id = session
        .open("Report.pdf", None, Arc::new(report), None)
        .unwrap();
    assert!(
        session
            .get(id)
            .unwrap()
            .words()
            .iter()
            .any(|word| word.text == "July.")
    );

    let start = Instant::now();
    let (session, ids, identical) = pair(old.clone(), Arc::new(old.to_vec()));
    assert_eq!(identical.rows.len(), 300);
    assert!(identical.text.is_empty());
    let identical_sources = ids.map(|id| VisualSource::new(&session, id));
    assert!(
        model::appearance(identical_sources, &identical.rows, &Cancellation::default())
            .unwrap()
            .is_empty()
    );
    eprintln!(
        "pages=300/301 scans=4 open_ocr_and_text_ms={:.2} appearance_ms={:.2} cancel_text_ms={:.2} cancel_appearance_ms={:.2} identical_ms={:.2}",
        text_time.as_secs_f64() * 1000.,
        visual_time.as_secs_f64() * 1000.,
        text_cancel_time.as_secs_f64() * 1000.,
        visual_cancel_time.as_secs_f64() * 1000.,
        start.elapsed().as_secs_f64() * 1000.,
    );
}
