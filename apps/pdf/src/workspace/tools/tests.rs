use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui_kit::{AppContext as _, Modifiers, TestAppContext, test::TestWindowExt};
use pdfcraft_engine::{BatesFormat, Edit, Hidden, Protection, Session, Watermark, pdfa};
use pdfcraft_render::{PageRenderer, RenderConfig};

use super::{
    Kind, Screen, Shown,
    copies::{Cleaning, Format},
    make::{
        Binding, Bookmarks, Job, Made, Numbers, OpenFiles, Order, Output, Source, Which, Work,
        deal, plan, stem,
    },
};
use crate::workspace::{
    dialogs::{
        export,
        tests::{page_text, source, synthetic_scan},
    },
    tests::{open, update_window},
};

fn used(path: &Path, used: &str) -> Source {
    Source {
        path: path.to_owned(),
        used: used.into(),
        cuts: Vec::new(),
    }
}

fn make(
    job: &Job,
    sources: &[Source],
    open: &OpenFiles,
    name: &str,
    order: &Order,
) -> Made<Vec<Output>> {
    super::make::make(job, sources, open, name, order, &Work::default())
}

fn made(job: Job, sources: &[Source]) -> Vec<Output> {
    let order = deal(&used_of(&job, sources), None);
    make(&job, sources, &OpenFiles::new(), "Made", &order).unwrap()
}

fn used_of(job: &Job, sources: &[Source]) -> Vec<Vec<usize>> {
    let pages = |source: &Source| {
        let bytes = super::as_pdf(&source.path, &OpenFiles::new()).unwrap();
        let count = Session::new().page_count_of("", &bytes).unwrap();
        job.pages(&source.used, count).unwrap()
    };
    sources.iter().map(pages).collect()
}

/// What each page says, by its first words.
fn pages(output: &Output) -> Vec<String> {
    let mut session = Session::new();
    let id = session
        .open("Made.pdf", None, output.bytes.clone(), None)
        .unwrap();
    let count = session.get(id).unwrap().info.pages.len();
    let mut reader = PageRenderer::new(output.bytes.clone(), RenderConfig::default());
    (0..count)
        .map(|page| page_text(&mut reader, page).trim().replace('\n', " "))
        .collect()
}

fn outline(bytes: Arc<Vec<u8>>) -> Vec<(String, usize)> {
    let mut session = Session::new();
    let id = session.open("Made.pdf", None, bytes, None).unwrap();
    let bookmarks = session.bookmark_page(id, 0, 100).unwrap();
    let rows = bookmarks.rows.iter();
    rows.map(|row| (row.title.clone(), row.page.unwrap()))
        .collect()
}

fn court() -> Binding {
    Binding {
        exhibits: Some(true),
        index: true,
        stamp: true,
        ..Binding::default()
    }
}

fn bundle(paths: &[PathBuf], binding: Binding) -> Arc<Vec<u8>> {
    let sources: Vec<_> = paths.iter().map(|path| used(path, "")).collect();
    made(Job::Bind(binding), &sources).remove(0).bytes
}

/// Two files of three and two pages, that say a1 to a3 and b1 to b2.
fn two(dir: &Path) -> [(PathBuf, Arc<Vec<u8>>); 2] {
    [
        source(dir, "First.pdf", "a1\u{c}a2\u{c}a3"),
        source(dir, "Second.pdf", "b1\u{c}b2"),
    ]
}

#[test]
fn combining_takes_the_written_pages_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let [(a, a_bytes), (b, _)] = two(dir.path());
    let sources = [used(&b, ""), used(&a, "3, 1")];
    let combined = made(Job::Bind(Binding::default()), &sources).remove(0);
    assert_eq!(combined.name, "Made");
    assert_eq!(pages(&combined), ["b1", "b2", "a3", "a1"]);
    assert_eq!(
        outline(combined.bytes),
        [("Second".into(), 0), ("First".into(), 2)]
    );
    assert_eq!(fs::read(&a).unwrap(), *a_bytes);

    // Contents, a blank page so that the second starts at the right, and no bookmarks.
    let binding = Binding {
        index: true,
        right_hand: true,
        bookmarks: Bookmarks::None,
        numbers: Numbers::Plain,
        ..Binding::default()
    };
    let job = Job::Bind(binding);
    let sources = [used(&a, ""), used(&b, "")];
    let planned = plan(
        &job,
        "Made",
        &[
            (stem(&a), vec![0, 1, 2], 3, vec![]),
            (stem(&b), vec![0, 1], 2, vec![]),
        ],
        &deal(&[vec![0, 1, 2], vec![0, 1]], None),
    );
    let bound = made(job, &sources).remove(0);
    let said = pages(&bound);
    assert_eq!(planned[0].pages, Some(said.len()));
    assert!(
        said[0].contains("Page 3") && said[0].contains("Page 7"),
        "{said:?}"
    );
    assert!(
        said[2].starts_with("a1") && said[6].starts_with("b1"),
        "{said:?}"
    );
    assert!(!said[1].contains('a') && !said[5].contains('b'), "{said:?}");
    assert!(outline(bound.bytes).is_empty());

    let wrong = make(
        &Job::Bind(Binding::default()),
        &[used(&a, "2-9")],
        &OpenFiles::new(),
        "Made",
        &[(0, 0)],
    );
    assert!(wrong.is_err());
}

#[test]
fn an_open_file_is_taken_as_it_is_in_its_tab() {
    let dir = tempfile::tempdir().unwrap();
    let [(a, _), (b, _)] = two(dir.path());
    let (_, edited) = source(dir.path(), "Edited.pdf", "Not saved yet");
    let open = [(a.clone(), (edited, None))].into();
    let sources = [used(&a, ""), used(&b, "")];
    let combined = make(
        &Job::Bind(Binding::default()),
        &sources,
        &open,
        "Made",
        &[(0, 0), (1, 0), (1, 1)],
    )
    .unwrap();
    assert_eq!(pages(&combined[0]), ["Not saved yet", "b1", "b2"]);
}

#[test]
fn pages_mix_split_and_come_out() {
    let dir = tempfile::tempdir().unwrap();
    let [(a, _), (b, _)] = two(dir.path());
    let both = [used(&a, ""), used(&b, "")];
    let mix = |backwards, run| {
        let order = deal(&used_of(&Job::Mix, &both), Some((backwards, run)));
        pages(&make(&Job::Mix, &both, &OpenFiles::new(), "Made", &order).unwrap()[0])
    };
    assert_eq!(mix(false, 1), ["a1", "b1", "a2", "b2", "a3"]);
    assert_eq!(mix(true, 1), ["a1", "b2", "a2", "b1", "a3"]);
    assert_eq!(mix(false, 2), ["a1", "a2", "b1", "b2", "a3"]);

    let names = |outputs: &[Output]| {
        let named = outputs.iter().map(|output| {
            let pages = pages(output);
            (output.name.clone(), pages.join(" "))
        });
        named.collect::<Vec<_>>()
    };
    let cut = Source {
        cuts: vec![1],
        ..used(&a, "")
    };
    assert_eq!(
        names(&made(Job::SplitAtCuts, &[cut])),
        [
            ("First 1".into(), "a1".into()),
            ("First 2-3".into(), "a2 a3".into())
        ]
    );
    assert_eq!(
        names(&made(Job::SplitEvery(2), &both)),
        [
            ("First 1-2".into(), "a1 a2".into()),
            ("First 3".into(), "a3".into()),
            ("Second 1-2".into(), "b1 b2".into())
        ]
    );
    let chosen = [used(&a, "2-3"), used(&b, "1")];
    assert_eq!(
        names(&made(Job::Extract { each: false }, &chosen)),
        [("Made".into(), "a2 a3 b1".into())]
    );
    // Without pages, nothing of that file.
    let chosen = [used(&a, "2"), used(&b, "")];
    assert_eq!(
        names(&made(Job::Extract { each: true }, &chosen)),
        [("First extract".into(), "a2".into())]
    );
}

#[test]
fn pages_of_two_files_go_in_any_order() {
    let dir = tempfile::tempdir().unwrap();
    let [(a, _), (b, _)] = two(dir.path());
    let both = [used(&a, ""), used(&b, "")];
    let order = [(1, 1), (0, 2), (0, 0), (1, 0)];
    let make = |job| {
        let output = make(&job, &both, &OpenFiles::new(), "Made", &order).unwrap();
        output.into_iter().next().unwrap()
    };
    assert_eq!(pages(&make(Job::Mix)), ["b2", "a3", "a1", "b1"]);
    let back = [(0, 2), (0, 1), (0, 0), (1, 1), (1, 0)];
    let job = Job::Extract { each: false };
    let back = super::tests::make(&job, &both, &OpenFiles::new(), "Made", &back).unwrap();
    assert_eq!(pages(&back[0]), ["a3", "a2", "a1", "b2", "b1"]);
    // Each file has one bookmark and one line of the contents, where it begins.
    let bound = make(Job::Bind(Binding {
        index: true,
        names: true,
        ..Binding::default()
    }));
    let said = pages(&bound);
    assert_eq!(said.len(), 5);
    let (second, first) = (
        said[0].find("Second").unwrap(),
        said[0].find("First").unwrap(),
    );
    assert!(second < first, "{said:?}");
    assert_eq!(said[0].matches("Page").count(), 2, "{said:?}");
    assert!(
        said[1].contains("b2") && said[1].contains("Second"),
        "{said:?}"
    );
    assert!(
        said[3].contains("a1") && said[3].contains("First"),
        "{said:?}"
    );
    assert_eq!(
        outline(bound.bytes)[1..],
        [("Second".into(), 1), ("First".into(), 2)]
    );
}

#[test]
fn changed_pages_go_to_copies() {
    let dir = tempfile::tempdir().unwrap();
    let [(a, a_bytes), _] = two(dir.path());
    let sizes = |job, written: &str| {
        let output = made(job, &[used(&a, written)]).remove(0);
        let mut session = Session::new();
        let id = session.open("Copy.pdf", None, output.bytes, None).unwrap();
        let pages = &session.get(id).unwrap().info.pages;
        let sizes = pages.iter().map(|page| [page.width, page.height]);
        (
            output.name,
            sizes.map(|size| size.map(f32::round)).collect::<Vec<_>>(),
        )
    };
    let (_, whole) = sizes(
        Job::Rotate {
            degrees: 180,
            which: Which::All,
        },
        "",
    );
    let [width, height] = whole[0];
    let turn = Job::Rotate {
        degrees: 90,
        which: Which::Odd,
    };
    assert_eq!(
        sizes(turn, ""),
        (
            "First rotated".into(),
            vec![[height, width], [width, height], [height, width]]
        )
    );
    let small = Job::Resize {
        size: [300., 400.],
        turns: true,
        fill: false,
    };
    assert_eq!(
        sizes(small, "2").1,
        [[width, height], [300., 400.], [width, height]]
    );
    assert_eq!(
        sizes(Job::Crop([10., 20., 30., 40.]), "1").1,
        [
            [width - 40., height - 60.],
            [width, height],
            [width, height]
        ]
    );
    assert_eq!(fs::read(&a).unwrap(), *a_bytes);
}

#[test]
fn a_bundle_numbers_and_stamps_its_exhibits() {
    let dir = tempfile::tempdir().unwrap();
    let [(a, _), (b, _)] = two(dir.path());
    let binding = Binding {
        covers: true,
        numbers: Numbers::Bates,
        ..court()
    };
    let bytes = bundle(&[b, a], binding);
    assert_eq!(
        outline(bytes.clone()),
        [
            ("Exhibit index".into(), 0),
            ("Exhibit A".into(), 1),
            ("Second".into(), 2),
            ("Exhibit B".into(), 4),
            ("First".into(), 5)
        ]
    );
    let mut reader = PageRenderer::new(bytes, RenderConfig::default());
    let index = page_text(&mut reader, 0);
    assert!(index.contains("Exhibit A — Page 2"), "{index}");
    assert!(index.contains("Exhibit B — Page 5"), "{index}");
    for (page, says) in [(2, "b1"), (3, "b2"), (5, "a1"), (6, "a2")] {
        let text = page_text(&mut reader, page);
        assert!(text.contains(says), "{text}");
        assert!(text.contains(&format!("{:06}", page + 1)), "{text}");
        // The first page of each has the stamp.
        assert_eq!(text.contains("Exhibit"), page == 2 || page == 5, "{text}");
    }
}

#[test]
fn an_index_of_two_pages_says_the_right_pages() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = source(dir.path(), "Evidence.pdf", "Evidence contents");
    let binding = Binding {
        exhibits: Some(false),
        bookmarks: Bookmarks::Files,
        ..court()
    };
    let bytes = bundle(&vec![path; 24], binding);
    let bookmarks: Vec<_> = outline(bytes.clone())
        .into_iter()
        .filter(|(title, _)| title.starts_with("Exhibit ") && title != "Exhibit index")
        .collect();
    let first = bookmarks[0].1;
    assert!(first > 1);
    let mut reader = PageRenderer::new(bytes, RenderConfig::default());
    let index: String = (0..first)
        .map(|page| page_text(&mut reader, page))
        .collect();
    assert_eq!(bookmarks.len(), 24);
    for (at, (title, page)) in bookmarks.iter().enumerate() {
        assert_eq!((title, *page), (&format!("Exhibit {}", at + 1), first + at));
        let entry = format!("{title} — Page {}", page + 1);
        assert!(index.contains(&entry), "{index}");
    }
    for (index, code) in [(25, "Z"), (26, "AA"), (51, "AZ"), (52, "BA")] {
        assert_eq!(super::make::exhibit_code(index, true), code);
    }
}

#[test]
fn stamped_and_numbered_bundle_passes_pdfa_preflight() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Evidence.pdf");
    let evidence = pdfcraft_create::from_text_embedded(
        "Evidence",
        "Evidence text",
        pdfcraft_create::LETTER,
        11.,
        "",
    )
    .unwrap();
    fs::write(
        &path,
        pdfcraft_cos::write_full(&evidence, &Default::default()).unwrap(),
    )
    .unwrap();

    let bytes = bundle(
        &[path],
        Binding {
            exhibits: Some(true),
            covers: true,
            ..court()
        },
    );
    let mut session = Session::new();
    let id = session.open("Bundle.pdf", None, bytes, None).unwrap();
    let mut settings = pdfcraft_engine::HeaderFooter {
        ..Default::default()
    };
    settings.text[5] = "<<Bates Number#6#1#A113-#>>".into();
    session
        .apply(
            id,
            pdfcraft_engine::Edit::AddHeaderFooter {
                pages: vec![0, 1, 2],
                settings,
                replace: false,
            },
        )
        .unwrap();
    let result = export::archival(session.save_bytes(id).unwrap(), None, 3).unwrap();
    assert!(result.issues.is_empty(), "{:?}", result.issues);
    let bytes = result.bytes.unwrap();
    let cos = pdfcraft_cos::Document::open(bytes.clone()).unwrap();
    assert_eq!(pdfa::declared(&cos).pdfa, Some((2, "B".into())));
    assert!(pdfa::verify(&cos, pdfa::Level::A2b).is_empty());
    let fonts: Vec<_> = cos
        .scan_objects()
        .filter_map(|(_, object)| {
            let dict = object.as_dict()?;
            (dict.name(b"Subtype") == Some(b"Type0"))
                .then(|| dict.name(b"BaseFont").unwrap().to_vec())
        })
        .collect();
    assert_eq!(fonts.len(), 5);
    assert!(
        fonts.iter().all(|name| name.get(6) == Some(&b'+')),
        "{fonts:?}"
    );

    let mut renderer = PageRenderer::new(bytes, RenderConfig::default());
    for (page, text) in ["Exhibit index", "Exhibit A", "Evidence text"]
        .into_iter()
        .enumerate()
    {
        let extracted = page_text(&mut renderer, page);
        assert!(extracted.contains(text), "{extracted}");
        assert!(
            extracted.contains(&format!("A113-{:06}", page + 1)),
            "{extracted}"
        );
        if page == 2 {
            assert!(extracted.contains("Exhibit A"), "{extracted}");
        }
    }
}

fn filing_packet(dir: &Path) -> PathBuf {
    use pdfcraft_engine::{Edit, HeaderFooter, sign::DigestAlg};

    let digital = dir.join("Digital.pdf");
    let scanned = dir.join("Scanned.bmp");
    let evidence = pdfcraft_create::from_text_embedded(
        "Digital evidence",
        "Digital evidence",
        pdfcraft_create::LETTER,
        12.,
        "",
    )
    .unwrap();
    fs::write(
        &digital,
        pdfcraft_cos::write_full(&evidence, &Default::default()).unwrap(),
    )
    .unwrap();
    fs::write(&scanned, synthetic_scan()).unwrap();
    let sources = [digital, scanned];
    let hashes = |paths: &[PathBuf]| {
        paths
            .iter()
            .map(|path| DigestAlg::Sha256.digest(&[&fs::read(path).unwrap()]))
            .collect::<Vec<_>>()
    };
    let original = hashes(&sources);
    let [digital, scanned] = &sources;
    let bytes = bundle(
        &[scanned.clone(), digital.clone()],
        Binding {
            covers: true,
            ..court()
        },
    );
    let mut session = Session::new();
    let id = session.open("Bundle.pdf", None, bytes, None).unwrap();
    let mut settings = HeaderFooter {
        ..Default::default()
    };
    settings.text[5] = "<<Bates Number#6#101#CASE-#>>".into();
    session
        .apply(
            id,
            Edit::AddHeaderFooter {
                pages: (0..5).collect(),
                settings,
                replace: false,
            },
        )
        .unwrap();
    let result = export::archival(session.save_full_bytes(id).unwrap(), None, 5).unwrap();
    assert!(
        result.can_save(true),
        "{:?} {:?}",
        result.issues,
        result.filing_issues
    );
    let output = dir.join("Filing packet.pdf");
    fs::write(&output, result.bytes.unwrap().as_slice()).unwrap();
    let reopened = Arc::new(fs::read(&output).unwrap());
    let id = session
        .open("Filing packet.pdf", None, reopened.clone(), None)
        .unwrap();
    let document = session.get(id).unwrap();
    assert_eq!(document.info.pages.len(), 5);
    assert!(!document.page_images(2).is_empty());
    assert!(document.page_images(4).is_empty());
    let outline = session.bookmark_page(id, 0, 100).unwrap();
    assert_eq!(
        outline
            .rows
            .iter()
            .map(|row| (row.title.as_str(), row.page))
            .collect::<Vec<_>>(),
        [
            ("Exhibit index", Some(0)),
            ("Exhibit A", Some(1)),
            ("Scanned", Some(2)),
            ("Exhibit B", Some(3)),
            ("Digital", Some(4))
        ],
    );
    let mut renderer = PageRenderer::new(reopened, RenderConfig::default());
    let index = page_text(&mut renderer, 0);
    assert!(index.contains("Exhibit A — Page 2"), "{index}");
    assert!(index.contains("Exhibit B — Page 4"), "{index}");
    for (page, marker) in [
        "Scanned.bmp",
        "Exhibit A",
        "Exhibit A",
        "Exhibit B",
        "Digital evidence",
    ]
    .iter()
    .enumerate()
    {
        let extracted = page_text(&mut renderer, page);
        assert!(extracted.contains(marker), "{extracted}");
        assert!(
            extracted.contains(&format!("CASE-{:06}", page + 101)),
            "{extracted}"
        );
    }
    assert_eq!(hashes(&sources), original);
    output
}

#[test]
fn mixed_filing_packet_preserves_source_hashes_and_reopens() {
    filing_packet(tempfile::tempdir().unwrap().path());
}

#[test]
#[ignore = "requires a pinned veraPDF CLI; set T127_VERAPDF to its absolute path"]
fn independent_filing_packet_verification() {
    let mut directory = tempfile::Builder::new();
    directory.prefix("filing-");
    let directory = match std::env::var_os("T127_FIXTURE_PARENT") {
        Some(parent) => directory.tempdir_in(parent).unwrap(),
        None => directory.tempdir().unwrap(),
    };
    let packet = filing_packet(directory.path());
    let tool = std::env::var_os("T127_VERAPDF").expect("T127_VERAPDF");
    let output = std::process::Command::new(tool)
        .args(["--flavour", "2b", "--format", "text"])
        .arg(&packet)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    println!("{stdout}{stderr}");
    assert!(output.status.success() && stdout.lines().any(|line| line.starts_with("PASS ")));
    if std::env::var_os("T127_FIXTURE_PARENT").is_some() {
        println!("Fixtures: {}", directory.keep().display());
    }
}

#[gpui_kit::test]
fn files_selected_in_the_explorer_are_combined_in_the_tools_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let [(a, a_bytes), (b, _)] = two(&root);
    let workspace = open(cx);
    update_window(cx, &workspace, |workspace, window, cx| {
        workspace.window_state.explorer_picks = [b.clone(), a.clone()].into();
        workspace.choose_tool(Kind::Combine, window, cx);
        assert_eq!(workspace.screens.active, Some(Screen::Tools));
        assert!(workspace.window_state.explorer_picks.is_empty());
    });
    cx.run_until_parked();
    let window = cx.windows()[0];
    let click = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    update_window(cx, &workspace, |workspace, window, cx| {
        let (_, planned) = workspace.tools.plan(cx).unwrap();
        assert_eq!(planned[0].pages, Some(5));
        // Another tool keeps the files, and shows their pages.
        workspace.choose_tool(Kind::Extract, window, cx);
        assert_eq!(workspace.tools.rows.len(), 2);
        assert_eq!(workspace.tools.shown, Shown::Pages);
        assert!(workspace.tools.plan(cx).is_err());
        let key = workspace.tools.rows[0].key;
        workspace.tools.click_page(key, 0, false, window, cx);
        workspace.tools.click_page(key, 2, true, window, cx);
        workspace.tools.click_page(key, 1, false, window, cx);
        assert_eq!(workspace.tools.rows[0].used.read(cx).value(), "1, 3");
        workspace.tools.start_over(window, cx);
        workspace.choose_tool(Kind::Combine, window, cx);
        workspace.tools.move_row(0, 1, window, cx);
    });
    click(cx, "tools-run");
    // It opens, saved beside the files that it was made of.
    let output = root.join("Combined.pdf");
    update_window(cx, &workspace, |workspace, window, cx| {
        assert!(workspace.tools.error.is_none());
        assert!(workspace.screens.active.is_none());
        let tab = workspace.documents.get_id(workspace.active.unwrap());
        assert_eq!(tab.unwrap().path, output);
        let bytes = Arc::new(fs::read(&output).unwrap());
        let mut reader = PageRenderer::new(bytes, RenderConfig::default());
        assert!(page_text(&mut reader, 0).contains("b1"));
        assert!(page_text(&mut reader, 4).contains("a3"));
        // The next begins with the PDF one reads, and never saves over another.
        workspace.choose_tool(Kind::Rotate, window, cx);
        assert_eq!(workspace.tools.rows.len(), 1);
        assert_eq!(workspace.tools.rows[0].path, output);
        workspace.close_screen(Screen::Tools, window, cx);
        assert!(workspace.active.is_some());
        assert_eq!(
            super::free_path(&root, "Combined", ".pdf"),
            root.join("Combined 2.pdf")
        );
    });
    assert_eq!(fs::read(&a).unwrap(), *a_bytes);
}

#[gpui_kit::test]
fn the_new_pdf_is_arranged_by_page(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let [(a, _), (b, _)] = two(&root);
    let workspace = open(cx);
    update_window(cx, &workspace, |workspace, window, cx| {
        workspace.use_tool(Kind::Mix, vec![a.clone(), b.clone()], window, cx);
    });
    cx.run_until_parked();
    update_window(cx, &workspace, |workspace, window, cx| {
        let [a, b] = [0, 1].map(|row| workspace.tools.rows[row].key);
        let tools = &mut workspace.tools;
        let texts = |tools: &super::Tools, cx: &gpui_kit::App| {
            [0, 1].map(|row| tools.rows[row].used.read(cx).value().to_string())
        };
        let dealt = [(a, 0), (b, 1), (a, 1), (b, 0), (a, 2)];
        assert_eq!(tools.sequence(cx), dealt);
        // Two selected pages go together, before another.
        tools.pick((a, 1), Modifiers::none(), cx);
        tools.pick((b, 0), Modifiers::shift(), cx);
        let both = tools.together((b, 0), &dealt);
        assert_eq!(both, [(a, 1), (b, 0)]);
        tools.place(&both, Some((a, 0)), window, cx);
        assert_eq!(tools.sequence(cx), [(a, 1), (b, 0), (a, 0), (b, 1), (a, 2)]);
        assert_eq!(texts(tools, cx), ["2-1, 3", "1-2"]);
        // A click leaves a page out, and another one puts it at the end.
        tools.click_page(a, 1, false, window, cx);
        assert_eq!(tools.sequence(cx), [(b, 0), (a, 0), (b, 1), (a, 2)]);
        tools.click_page(a, 1, false, window, cx);
        assert_eq!(tools.sequence(cx).last(), Some(&(a, 1)));
        // What is written for a file takes the place of its pages.
        let field = tools.rows[0].used.clone();
        field.update(cx, |field, cx| field.set_value("3", window, cx));
        tools.pages_written(a, window, cx);
        assert_eq!(tools.sequence(cx), [(b, 0), (a, 2), (b, 1)]);
        assert_eq!(tools.plan(cx).unwrap().1[0].pages, Some(3));
        // Nothing of a file is not all of it.
        tools.leave_out(&[(a, 2)], window, cx);
        assert_eq!(tools.sequence(cx), [(b, 0), (b, 1)]);
        tools.start_over(window, cx);
        assert_eq!(tools.sequence(cx), dealt);
    });
}

/// Lines of ink on white, that fall `degrees` to the right.
fn crooked(degrees: f64) -> Vec<u8> {
    let (width, height) = (850_u32, 1100_u32);
    let slope = degrees.to_radians().tan();
    let mut picture = image::RgbImage::from_pixel(width, height, image::Rgb([246, 244, 238]));
    for y in 0..height {
        for x in 100..750 {
            let level = f64::from(y) - f64::from(x) * slope;
            // Letters, with room between them and between the lines.
            if (150. ..950.).contains(&level) && level % 28. < 10. && x % 13 < 8 {
                picture.put_pixel(x, y, image::Rgb([30, 30, 34]));
            }
        }
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn drawn(bytes: Arc<Vec<u8>>) -> pdfcraft_render::RenderedPage {
    let mut reader = PageRenderer::new(bytes, RenderConfig::default());
    reader.render(Default::default())
}

#[test]
fn scans_are_whitened_and_made_level() {
    let dir = tempfile::tempdir().unwrap();
    let scan = dir.path().join("Scan.png");
    let slant = |degrees: f64| {
        let picture = image::load_from_memory(&crooked(degrees)).unwrap();
        super::straighten::slant(&picture.to_rgba8(), 850, 1100)
    };
    for degrees in [-4., -0.7, 1.3, 3.] {
        let found = slant(degrees).unwrap();
        assert!((f64::from(found) - degrees).abs() < 0.2, "{found}");
    }
    assert_eq!(slant(0.), None);

    fs::write(&scan, crooked(2.5)).unwrap();
    let (text, text_bytes) = source(dir.path(), "Text.pdf", "Not a scan");
    let job = Job::Clean(Cleaning {
        strength: 50,
        straighten: true,
        photos: false,
    });
    let outputs = made(job, &[used(&scan, ""), used(&text, "")]);
    assert_eq!(outputs[0].name, "Scan cleaned");
    let page = drawn(outputs[0].bytes.clone());
    let left = super::straighten::slant(&page.rgba, page.width as usize, page.height as usize);
    assert_eq!(left, None);
    let middle = (page.height / 2 * page.width + 8) as usize * 4;
    assert!(page.rgba[middle..middle + 3].iter().all(|part| *part > 250));
    // One that is no scan is as it was.
    assert_eq!(pages(&outputs[1]), ["Not a scan"]);
    assert_eq!(fs::read(&text).unwrap(), *text_bytes);
}

#[test]
fn copies_are_marked_numbered_and_protected() {
    let dir = tempfile::tempdir().unwrap();
    let [(a, a_bytes), (b, _)] = two(dir.path());
    let both = [used(&a, "2"), used(&b, "")];
    let mark = Watermark {
        text: "DRAFT".into(),
        ..Watermark::default()
    };
    let marked = made(Job::Watermark(mark), &both);
    assert_eq!(marked[0].name, "First watermarked");
    let said = pages(&marked[0]);
    let is_marked = said.iter().map(|page| page.contains("DRAFT"));
    assert_eq!(is_marked.collect::<Vec<_>>(), [false, true, false]);

    let format = BatesFormat {
        start: 9,
        digits: 4,
        prefix: "ABC".into(),
        suffix: String::new(),
        position: 5,
    };
    let job = Job::Bates {
        format,
        by_number: true,
    };
    let files = [(stem(&a), vec![], 3, vec![]), (stem(&b), vec![], 2, vec![])];
    let planned = plan(&job, "", &files, &[]);
    let whole = [used(&a, ""), used(&b, "")];
    let numbered = made(job, &whole);
    for (output, planned) in numbered.iter().zip(&planned) {
        assert_eq!(output.name, planned.name);
    }
    assert_eq!(numbered[1].name, "ABC0012-ABC0013");
    assert!(pages(&numbered[0])[0].contains("ABC0009"));
    assert!(pages(&numbered[1])[1].contains("ABC0013"));

    let protection = Protection {
        open_password: Some("open sesame".into()),
        permissions_password: Some("the owner".into()),
        ..Protection::default()
    };
    let protected = made(Job::Protect(protection), &whole).remove(0).bytes;
    let mut session = Session::new();
    let mut open = |password| session.open("a", None, protected.clone(), password).ok();
    assert!(open(None).is_none() && open(Some("wrong")).is_none());
    let id = open(Some("open sesame")).unwrap();
    let doc = session.get(id).unwrap();
    assert!(!doc.allows_copying() && !doc.allows_modification() && doc.allows_printing());
    assert_eq!(fs::read(&a).unwrap(), *a_bytes);
}

#[test]
fn what_is_hidden_leaves_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Letter.pdf");
    let mut session = Session::new();
    let bytes = session
        .create_from_text("Secret title", "Dear all")
        .unwrap();
    let id = session.open("Letter.pdf", None, bytes, None).unwrap();
    session
        .apply(
            id,
            Edit::AddBookmark {
                title: "Start".into(),
                page: 0,
                parent: vec![],
                index: 0,
                left: None,
                top: None,
            },
        )
        .unwrap();
    fs::write(&path, session.save_bytes(id).unwrap().as_slice()).unwrap();
    let which: Vec<_> = super::copies::usually_hidden()
        .iter()
        .map(|id| Hidden::from_id(id).unwrap())
        .collect();
    let work = Work::default();
    let make = |path: &Path| {
        let sources = [used(path, "")];
        let job = Job::Hidden(which.clone());
        let made = super::make::make(&job, &sources, &OpenFiles::new(), "", &[], &work);
        made.unwrap().remove(0).bytes
    };
    let clean = make(&path);
    let id = session
        .open("Clean.pdf", None, clean.clone(), None)
        .unwrap();
    let doc = session.get(id).unwrap();
    assert_eq!(doc.info_value("Title"), None);
    let left = doc.hidden_info_of(&which);
    assert!(left.iter().all(|(_, count)| *count == 0), "{left:?}");
    assert_eq!(outline(clean.clone()), [("Start".into(), 0)]);
    let notes = work.notes();
    assert!(notes[0].contains("Author, title"), "{notes:?}");
    // Nothing is left to find, and a copy comes out all the same.
    fs::write(&path, clean.as_slice()).unwrap();
    make(&path);
    assert!(work.notes()[0].contains("nothing hidden"));
}

#[test]
fn pages_are_exported_to_other_formats() {
    let dir = tempfile::tempdir().unwrap();
    let [(a, _), (b, _)] = two(dir.path());
    let export = |format, sources: &[Source]| {
        let made = made(Job::Export { format, dpi: 96 }, sources);
        let named = made.iter();
        let names: Vec<_> = named
            .map(|output| format!("{}.{}", output.name, output.extension))
            .collect();
        (names, made)
    };
    let (names, made) = export(Format::Text, &[used(&a, "2-3"), used(&b, "")]);
    assert_eq!(names, ["First.txt", "Second.txt"]);
    assert_eq!(made[0].bytes.as_slice(), b"a2\n\x0ca3\n");
    let (names, made) = export(Format::Png, &[used(&a, "2-3")]);
    assert_eq!(names, ["First 2.png", "First 3.png"]);
    assert!(image::load_from_memory(&made[1].bytes).is_ok());
    for (format, name) in [
        (Format::Word, "First.docx"),
        (Format::PowerPoint, "First.pptx"),
    ] {
        let (names, made) = export(format, &[used(&a, "1")]);
        assert_eq!(names, [name]);
        assert!(made[0].bytes.starts_with(b"PK"));
    }
}

#[test]
fn a_job_that_is_stopped_makes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let [(a, _), _] = two(dir.path());
    let work = Work::default();
    work.cancel.cancel();
    let job = Job::Reduce { smallest: false };
    let made = super::make::make(&job, &[used(&a, "")], &OpenFiles::new(), "", &[], &work);
    assert!(made.is_err());
}

#[gpui_kit::test]
fn settings_of_a_tool_are_saved_and_come_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [(a, _), _] = two(&dir.path().canonicalize().unwrap());
    let workspace = open(cx);
    let name = |workspace: &super::Workspace| {
        let fields = workspace.tools.fields.as_ref().unwrap();
        (
            fields.saved.clone(),
            fields.prefix.clone(),
            fields.passwords[0].clone(),
        )
    };
    update_window(cx, &workspace, |workspace, window, cx| {
        workspace.use_tool(Kind::Bates, vec![a.clone()], window, cx);
        let (saved, prefix, password) = name(workspace);
        for (field, text) in [(saved, "Smith"), (prefix, "SM-"), (password, "hush")] {
            field.update(cx, |field, cx| field.set_value(text, window, cx));
        }
        workspace
            .tools
            .change(|options| options.position = 2, window, cx);
        workspace.save_tool(window, cx);
        assert_eq!(workspace.saved_tool_names(cx), ["Smith"]);
        let written = serde_json::to_string(cx.global::<crate::settings::Settings>()).unwrap();
        assert!(written.contains("SM-") && !written.contains("hush"));
        // The next time.
        let read: crate::settings::Settings = serde_json::from_str(&written).unwrap();
        cx.set_global(read);
        workspace
            .tools
            .change(|options| options.position = 5, window, cx);
        name(workspace)
            .1
            .update(cx, |field, cx| field.set_value("", window, cx));
        workspace.use_saved_tool("Smith", window, cx);
    });
    cx.run_until_parked();
    update_window(cx, &workspace, |workspace, window, cx| {
        assert_eq!(workspace.tools.options.position, 2);
        assert_eq!(name(workspace).1.read(cx).value(), "SM-");
        workspace.set_tool_kind(Kind::Reduce, window, cx);
        assert!(workspace.saved_tool_names(cx).is_empty());
        workspace.set_tool_kind(Kind::Bates, window, cx);
        workspace.delete_saved_tool("Smith", window, cx);
        assert!(workspace.saved_tool_names(cx).is_empty());
    });
}
