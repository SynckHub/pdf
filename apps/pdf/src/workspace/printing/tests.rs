use gpui_kit::{AppContext as _, Global, Task, TestAppContext};
use pdfcraft_engine::{AddedText, Edit, Printing, Protection};
use pdfcraft_render::{PageRenderer, RenderConfig};

use super::*;
use crate::reader::text_request;

pub(super) struct PrintSink(pub fn(PrintJob<PdfPrint>) -> printing::Submission);

impl Global for PrintSink {}

fn add_text(page: usize, text: &str) -> Edit {
    Edit::AddText {
        page,
        text: AddedText {
            rect: [36., 36., 240., 70.],
            text: text.into(),
            size: 18.,
            ..Default::default()
        },
    }
}

fn protected(printing: Printing) -> Arc<Vec<u8>> {
    let mut session = Session::new();
    let blank = session.create_blank(360., 480., 1).unwrap();
    let id = session.open("Fixture.pdf", None, blank, None).unwrap();
    session.apply(id, add_text(0, "Restricted text")).unwrap();
    session
        .apply(
            id,
            Edit::Protect(Protection {
                open_password: Some("test-user".into()),
                permissions_password: Some("test-owner".into()),
                printing,
                ..Default::default()
            }),
        )
        .unwrap();
    session.save_bytes(id).unwrap()
}

fn print_text(print: &PdfPrint, page: usize) -> String {
    let mut renderer = PageRenderer::new(print.bytes.clone(), RenderConfig::default());
    let text = renderer.render(text_request(page)).text.unwrap();
    text.text_of(0..text.glyphs.len())
}

#[test]
fn user_password_allows_only_the_permitted_print_representation() {
    let mut session = Session::new();
    for printing in [Printing::None, Printing::Low, Printing::High] {
        let id = session
            .open("Fixture.pdf", None, protected(printing), Some("test-user"))
            .unwrap();
        let prepared = PdfPrint::prepare(&session, id);
        if printing == Printing::None {
            assert_eq!(
                prepared.unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            continue;
        }
        let prepared = prepared.unwrap();
        let copy = session
            .open("Print copy.pdf", None, prepared.bytes.clone(), None)
            .unwrap();
        let output = session.get(copy).unwrap();
        assert!(!output.info.encrypted);
        if printing == Printing::Low {
            assert_eq!(print_text(&prepared, 0), "");
            let cos = pdfcraft_cos::Document::open(prepared.bytes.clone()).unwrap();
            let dimensions: Vec<_> = pdfcraft_cos::reachable_objects(&cos)
                .unwrap()
                .into_iter()
                .filter_map(|num| {
                    let object = cos.get(pdfcraft_cos::ObjRef::new(num, cos.generation(num)));
                    let dict = object.as_dict()?;
                    (dict.name(b"Subtype")? == b"Image")
                        .then(|| (dict.int(b"Width").unwrap(), dict.int(b"Height").unwrap()))
                })
                .collect();
            assert_eq!(dimensions, [(750, 1000)]);
        } else {
            assert_eq!(print_text(&prepared, 0), "Restricted text");
        }
    }
}

#[gpui_kit::test]
fn forbidden_file_never_reaches_submission(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Restricted.pdf");
    let bytes = protected(Printing::None);
    std::fs::write(&path, bytes.as_slice()).unwrap();
    let workspace = super::super::tests::open(cx);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        cx.set_global(PrintSink(|_| panic!("printing is forbidden")));
        workspace.update(cx, |workspace, cx| {
            let prepared = workspace
                .session
                .prepare_open("Fixture.pdf", None, bytes.clone(), Some("test-user"))
                .unwrap();
            let identity = publish::file_identity(&path).unwrap().unwrap();
            workspace.install_pdf(path, prepared, bytes, identity, cx);
            workspace.print(window, cx);
            let mut args = fluent_bundle::FluentArgs::new();
            args.set("error", tr("pdf-print-forbidden").to_string());
            assert_eq!(workspace.status, Some(tr_args("print-job-error", &args)));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn cancel_preserves_source_working_copy_and_history(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Mixed.pdf");
    let original = Session::new().create_blank(612., 792., 1).unwrap();
    std::fs::write(&path, original.as_slice()).unwrap();
    let workspace = super::super::tests::open(cx);
    let (id, working) = cx
        .update_window(cx.windows()[0], |_, window, cx| {
            cx.set_global(PrintSink(|job| {
                assert_eq!(job.document.page_count(), 2);
                assert_eq!(job.document.page_size(0), (612., 792.));
                assert_eq!(job.document.page_size(1), (792., 612.));
                assert_eq!(print_text(&job.document, 0), "");
                assert_eq!(print_text(&job.document, 1), "Unsaved landscape");
                Ok(Task::ready(Ok(printing::Outcome::Cancelled)))
            }));
            workspace.update(cx, |workspace, cx| {
                // Each save stamps the time; a real clock can tick between the
                // two saves this test compares.
                workspace.session = Session::new().with_clock(|| 1_700_000_000);
                workspace.open_path(path.clone(), cx);
                let id = workspace.active.unwrap();
                assert!(workspace.apply_edit(
                    id,
                    Edit::InsertBlankPage {
                        at: 1,
                        width: 720.,
                        height: 360.,
                    },
                    1,
                    cx,
                ));
                assert!(workspace.apply_edit(id, add_text(1, "Unsaved landscape"), 1, cx));
                let working = workspace.session.save_bytes(id).unwrap();
                workspace.print(window, cx);
                (id, working)
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let workspace = workspace.read(cx);
        let doc = workspace.session.get(id).unwrap();
        assert!(doc.dirty);
        assert_eq!(doc.undo_depth(), 2);
        assert!(doc.redo_label().is_none());
        assert_eq!(workspace.session.save_bytes(id).unwrap(), working);
        assert_eq!(std::fs::read(path).unwrap(), *original);
    });
}
