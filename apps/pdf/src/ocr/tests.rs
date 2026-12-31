use std::{
    io::Write,
    process::Command,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};

use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest};

use super::{read as read_async, *};
use crate::reader::{TextPoint, TextSelection, text_request};

fn read(shot: OcrShot, language: Option<&str>) -> Result<Vec<PlacedWord>, Error> {
    futures_lite::future::block_on(read_async(shot, language, &Cancellation::default(), None))
}

struct Fixture {
    name: &'static str,
    rotation: u16,
    crop: &'static str,
    language: &'static str,
    contents: &'static str,
    words: &'static [&'static str],
}

const ENGLISH: &str = "BT /F 16 Tf 43 365 Td (Recognition makes scans searchable.) Tj 0 -29 Td (The reader keeps this paragraph visible.) Tj ET";

const FIXTURES: &[Fixture] = &[
    Fixture {
        name: "rotated",
        rotation: 90,
        crop: "",
        language: "en-US",
        contents: "0 1 -1 0 360 0 cm BT /F 19 Tf 43 266 Td (Recognition makes scans searchable.) Tj 0 -29 Td (The reader keeps this paragraph visible.) Tj ET",
        words: &["Recognition", "searchable.", "paragraph"],
    },
    Fixture {
        name: "cropped",
        rotation: 0,
        crop: "/CropBox [23 48 349 421]",
        language: "en",
        contents: ENGLISH,
        words: &["Recognition", "searchable.", "paragraph"],
    },
    Fixture {
        name: "columns",
        rotation: 0,
        crop: "",
        language: "en-US",
        contents: "BT /F 18 Tf 42 356 Td (First column) Tj 0 -25 Td (Contract terms) Tj 173 25 Td (Separate column) Tj 0 -25 Td (Payment terms) Tj ET",
        words: &["First", "Contract", "Separate", "Payment"],
    },
    Fixture {
        name: "spanish",
        rotation: 0,
        crop: "",
        language: "es-ES",
        contents: r"BT /F 19 Tf 46 360 Td (Informaci\363n de Espa\361a.) Tj 0 -28 Td (La jurisdicci\363n est\341 en Madrid.) Tj ET",
        words: &["Información", "España.", "jurisdicción", "está"],
    },
];

impl Fixture {
    fn pdf(&self, image: Option<(u32, u32, Vec<u8>)>, view: bool) -> Arc<Vec<u8>> {
        self.pdf_with_layer(image, view, "")
    }

    fn pdf_with_layer(
        &self,
        image: Option<(u32, u32, Vec<u8>)>,
        view: bool,
        layer: &str,
    ) -> Arc<Vec<u8>> {
        let catalog = format!(
            "<< /Type /Catalog /Pages 2 0 R /Lang ({}) >>",
            self.language
        );
        let (crop, rotation) = if view {
            (self.crop, self.rotation)
        } else {
            ("", 0)
        };
        let resource = if image.is_some() {
            "/XObject << /Scan 5 0 R >> /Font << /F 6 0 R >>"
        } else {
            "/Font << /F 5 0 R >>"
        };
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 360 480] {crop} /Rotate {rotation}
                /Resources << {resource} >> /Contents 4 0 R >>"
        );
        let font =
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
        let (commands, asset) = match image {
            Some((width, height, gray)) => (
                format!("q 360 0 0 480 0 0 cm /Scan Do Q\n{layer}"),
                stream(
                    &format!(
                        "/Type /XObject /Subtype /Image /Width {width} /Height {height}
                            /ColorSpace /DeviceGray /BitsPerComponent 8"
                    ),
                    &gray,
                ),
            ),
            None => (self.contents.to_owned(), font.to_vec()),
        };
        let objects = [
            catalog.into_bytes(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            page.into_bytes(),
            stream("", commands.as_bytes()),
            asset,
            font.to_vec(),
        ];
        let mut bytes = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            writeln!(bytes, "{} 0 obj", index + 1).unwrap();
            bytes.extend_from_slice(object);
            bytes.extend_from_slice(b"\nendobj\n");
        }
        let xref = bytes.len();
        write!(bytes, "xref\n0 7\n0000000000 65535 f \n").unwrap();
        for offset in offsets {
            writeln!(bytes, "{offset:010} 00000 n ").unwrap();
        }
        write!(
            bytes,
            "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .unwrap();
        Arc::new(bytes)
    }

    fn scan(&self) -> Arc<Vec<u8>> {
        self.scan_with_layer("")
    }

    fn scan_with_layer(&self, layer: &str) -> Arc<Vec<u8>> {
        let page = renderer(self.pdf(None, false)).render(RenderRequest {
            scale: 3.,
            ..Default::default()
        });
        assert!(page.error.is_none());
        let (pixels, remainder) = page.rgba.as_chunks::<4>();
        assert!(remainder.is_empty());
        let gray = pixels.iter().map(|pixel| pixel[0]).collect();
        self.pdf_with_layer(Some((page.width, page.height, gray)), true, layer)
    }
}

#[test]
fn mixed_range_preserves_existing_text_and_reopens_as_one_edit() {
    let rotated = &FIXTURES[0];
    let partial = &FIXTURES[1];
    let spanish = &FIXTURES[3];
    let sources = [
        ("outside.pdf".into(), spanish.scan()),
        ("rotated.pdf".into(), rotated.scan()),
        (
            "partial.pdf".into(),
            partial.scan_with_layer(
                "BT /F 16 Tf 3 Tr 43 365 Td (Recognition makes scans searchable.) Tj ET",
            ),
        ),
        ("spanish.pdf".into(), spanish.scan()),
        ("text.pdf".into(), partial.pdf(None, true)),
    ];
    let mut session = Session::new();
    let original = session.combine(&sources).unwrap();
    let id = session
        .open("Exhibit.pdf", None, original.clone(), None)
        .unwrap();
    let before = renderer(original.clone())
        .render(text_request(2))
        .text
        .unwrap();
    assert_eq!(
        before.text_of(0..before.glyphs.len()),
        "Recognition makes scans searchable.",
    );
    let mut scan = Scan::new(&session, id, &[1, 2, 3, 4]).unwrap();
    scan.skip_text_only_pages(&Cancellation::default());
    assert_eq!(scan.job.pages, [1, 2, 3]);
    let mut steps = scan.job.steps();
    let words = (1..=3)
        .map(|page| {
            let shot = steps.next_page().unwrap().unwrap();
            let words = read(shot, None).unwrap();
            assert!(!words.is_empty(), "page {page}");
            (page, words)
        })
        .collect();
    assert!(steps.next_page().is_none());
    session.apply(id, searchable_layer(words)).unwrap();
    assert_eq!(session.get(id).unwrap().undo_depth(), 1);
    let saved = session.save_bytes(id).unwrap();
    assert!(saved.starts_with(&original));
    let mut reopened = Session::new();
    let reopened_id = reopened
        .open("Exhibit.pdf", None, saved.clone(), None)
        .unwrap();
    assert!(!reopened.get(reopened_id).unwrap().dirty);
    let mut output = renderer(saved);
    assert!(output.render(text_request(0)).text.unwrap().is_empty());

    for (page, fixture, expected) in [
        (1, rotated, "Recognition makes scans searchable."),
        (2, partial, "The reader keeps this paragraph visible."),
        (3, spanish, "Información de España."),
    ] {
        let text = output.render(text_request(page)).text.unwrap();
        let [hit] = text
            .find(expected)
            .try_into()
            .unwrap_or_else(|hits: Vec<_>| {
                panic!(
                    "page {page}: wanted one {expected:?}, found {hits:?} in {:?}",
                    text.text_of(0..text.glyphs.len())
                );
            });
        let selection = TextSelection::new(
            TextPoint {
                page,
                glyph: hit.start,
            },
            TextPoint {
                page,
                glyph: hit.end - 1,
            },
        );
        assert_eq!(selection.copy(&mut output).as_deref(), Some(expected));
        let printed = renderer(fixture.pdf(None, true))
            .render(text_request(0))
            .text
            .unwrap();
        let reference = printed.line_rects(printed.find(expected).pop().unwrap());
        let actual = text.line_rects(hit);
        assert_eq!(reference.len(), actual.len());
        for (reference, actual) in reference.into_iter().zip(actual) {
            for ((reference, actual), tolerance) in
                reference.into_iter().zip(actual).zip([5., 8., 5., 8.])
            {
                assert!(
                    (reference - actual).abs() <= tolerance,
                    "page {page}: {reference} vs {actual}"
                );
            }
        }
    }
    let after = output.render(text_request(2)).text.unwrap();
    let [hit] = after
        .find("Recognition makes scans searchable.")
        .try_into()
        .unwrap();
    assert_eq!(&after.glyphs[hit], before.glyphs.as_slice());
    session.undo(id).unwrap();
    assert_eq!(session.save_bytes(id).unwrap(), original);
    assert_eq!(session.get(id).unwrap().undo_depth(), 0);
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut bytes = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    bytes.extend_from_slice(data);
    bytes.extend_from_slice(b"\nendstream");
    bytes
}

fn renderer(bytes: Arc<Vec<u8>>) -> PageRenderer {
    PageRenderer::new(bytes, RenderConfig::default())
}

fn open_scan(fixture: &Fixture, original: &Arc<Vec<u8>>) -> (Session, DocId) {
    let mut session = Session::new();
    let id = session
        .open(fixture.name, None, original.clone(), None)
        .unwrap();
    (session, id)
}

#[test]
fn native_recognitions_submitted_together_under_render_load() {
    recognize_fixture_batch(|| {});
}

fn recognize_fixture_batch(before_reads: impl FnOnce()) {
    let shots: Vec<_> = FIXTURES
        .iter()
        .map(|fixture| {
            let (session, id) = open_scan(fixture, &fixture.scan());
            Scan::new(&session, id, &[0])
                .unwrap()
                .job
                .steps()
                .next_page()
                .unwrap()
                .unwrap()
        })
        .collect();
    before_reads();
    let start = Barrier::new(shots.len() + 1);
    thread::scope(|scope| {
        let workers: Vec<_> = FIXTURES
            .iter()
            .zip(shots)
            .map(|(fixture, shot)| {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    let words = read(shot, Some(fixture.language))
                        .unwrap_or_else(|error| panic!("{}: {error:?}", fixture.name));
                    for expected in fixture.words {
                        assert!(
                            words.iter().any(|word| word.text == *expected),
                            "{}: missing {expected:?}",
                            fixture.name
                        );
                    }
                })
            })
            .collect();
        start.wait();
        for fixture in FIXTURES {
            let (session, id) = open_scan(fixture, &fixture.scan());
            Scan::new(&session, id, &[0])
                .unwrap()
                .job
                .steps()
                .next_page()
                .unwrap()
                .unwrap();
        }
        for worker in workers {
            worker.join().unwrap();
        }
    });
}

#[test]
#[ignore = "20 rounds with two fresh processes competing for native Vision"]
fn native_recognition_under_cross_process_load() {
    const GATE: &str = "FOLIO_TEST_VISION_GATE";
    if let Some(directory) = std::env::var_os(GATE) {
        let directory = std::path::PathBuf::from(directory);
        let side = std::env::var("FOLIO_TEST_VISION_SIDE").unwrap();
        let peer = if side == "a" { "b" } else { "a" };
        let mut start = Instant::now();
        recognize_fixture_batch(|| {
            std::fs::write(directory.join(&side), []).unwrap();
            let ready = directory.join(peer);
            while !ready.exists() {
                assert!(
                    start.elapsed() < Duration::from_secs(60),
                    "peer never became ready"
                );
                thread::sleep(Duration::from_millis(10));
            }
            start = Instant::now();
        });
        eprintln!(
            "process {}: four scans in {:.3}s",
            std::process::id(),
            start.elapsed().as_secs_f64()
        );
        return;
    }

    let exe = std::env::current_exe().unwrap();
    let name = concat!(
        module_path!(),
        "::native_recognition_under_cross_process_load"
    );
    // The test harness prints names relative to the crate root.
    let (_, name) = name.split_once("::").unwrap();
    for round in 1..=20 {
        let directory = tempfile::tempdir().unwrap();
        thread::scope(|scope| {
            let run = |side| {
                Command::new(&exe)
                    .args(["--ignored", "--exact", name, "--nocapture"])
                    .env(GATE, directory.path())
                    .env("FOLIO_TEST_VISION_SIDE", side)
                    .output()
                    .unwrap()
            };
            let first = scope.spawn(move || run("a"));
            let second = run("b");
            for child in [first.join().unwrap(), second] {
                let stdout = String::from_utf8_lossy(&child.stdout);
                let stderr = String::from_utf8_lossy(&child.stderr);
                assert!(
                    child.status.success()
                        && directory.path().join("a").exists()
                        && directory.path().join("b").exists(),
                    "round {round}: {}\n{stdout}{stderr}",
                    child.status
                );
                eprint!("round {round:02}, {stderr}");
            }
        });
    }
}

#[test]
fn native_scan_layer_aligns_selects_finds_copies_and_saves_incrementally() {
    for fixture in FIXTURES {
        let original = fixture.scan();
        let (mut session, id) = open_scan(fixture, &original);
        let scan = Scan::new(&session, id, &[0]).unwrap();
        assert_eq!(scan.language.as_deref(), Some(fixture.language));
        let language = scan.language.clone();
        let shot = scan.job.steps().next_page().unwrap().unwrap();
        let words = read(shot, language.as_deref()).unwrap();
        assert!(!words.is_empty(), "{}", fixture.name);
        let edit = searchable_layer(vec![(0, words)]);

        let mut source = renderer(original.clone());
        assert!(source.render(text_request(0)).text.unwrap().is_empty());
        session.apply(id, edit).unwrap();
        let saved = session.save_bytes(id).unwrap();
        session.check_save(id, &saved).unwrap();
        assert!(saved.starts_with(&original));
        assert!(saved.len() > original.len());

        let mut saved_pdf = renderer(saved.clone());
        let text = saved_pdf.render(text_request(0)).text.unwrap();
        let expected = renderer(fixture.pdf(None, true))
            .render(text_request(0))
            .text
            .unwrap();
        for word in fixture.words {
            let [hit] = text.find(word).try_into().unwrap_or_else(|hits: Vec<_>| {
                panic!(
                    "{}: wanted one {word:?}, got {hits:?} in {:?}",
                    fixture.name,
                    text.text_of(0..text.glyphs.len())
                );
            });
            let expected_hit = expected.find(word).pop().unwrap();
            let [actual]: [[f32; 4]; 1] = text.line_rects(hit.clone()).try_into().unwrap();
            let [printed]: [[f32; 4]; 1] = expected.line_rects(expected_hit).try_into().unwrap();
            for ((measured, reference), tolerance) in
                actual.into_iter().zip(printed).zip([5., 8., 5., 8.])
            {
                assert!(
                    (measured - reference).abs() <= tolerance,
                    "{}: {word} OCR box {actual:?}, print {printed:?}",
                    fixture.name
                );
            }
            let selection = TextSelection::new(
                TextPoint {
                    page: 0,
                    glyph: hit.start,
                },
                TextPoint {
                    page: 0,
                    glyph: hit.end - 1,
                },
            );
            assert_eq!(selection.copy(&mut saved_pdf).as_deref(), Some(*word));
        }
        let request = RenderRequest::default();
        assert_eq!(
            &*source.render(request).rgba,
            &*saved_pdf.render(request).rgba,
            "{}",
            fixture.name
        );

        session.undo(id).unwrap();
        assert_eq!(session.save_bytes(id).unwrap(), original);
        let mut undone = renderer(session.get(id).unwrap().display.clone());
        assert!(undone.render(text_request(0)).text.unwrap().is_empty());
        session.redo(id).unwrap();
        let mut redone = renderer(session.get(id).unwrap().display.clone());
        assert_eq!(redone.render(text_request(0)).text.unwrap(), text);
        assert!(session.save_bytes(id).unwrap().starts_with(&original));
    }
}

#[test]
#[ignore = "release OCR timings and optional capture fixture export"]
fn scan_release_timings() {
    for fixture in FIXTURES {
        let original = fixture.scan();
        if let Some(directory) = std::env::var_os("PDF_OCR_FIXTURES") {
            std::fs::write(
                std::path::PathBuf::from(directory).join(format!("{}.pdf", fixture.name)),
                &*original,
            )
            .unwrap();
        }
        for pass in 1..=6 {
            let (mut session, id) = open_scan(fixture, &original);
            let start = Instant::now();
            let scan = Scan::new(&session, id, &[0]).unwrap();
            let language = scan.language.clone();
            let shot = scan.job.steps().next_page().unwrap().unwrap();
            let raster = start.elapsed();
            let start = Instant::now();
            let words = read(shot, language.as_deref()).unwrap();
            let read = start.elapsed();
            let start = Instant::now();
            let count = words.len();
            session
                .apply(id, searchable_layer(vec![(0, words)]))
                .unwrap();
            let edit = start.elapsed();
            let ms = |time: std::time::Duration| time.as_secs_f64() * 1_000.;
            eprintln!(
                "{} pass {pass}: {count} words, raster={:.2} ms read={:.2} ms edit={:.2} ms total={:.2} ms",
                fixture.name,
                ms(raster),
                ms(read),
                ms(edit),
                ms(raster + read + edit)
            );
        }
    }
}
