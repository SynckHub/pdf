use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui_kit::{AppContext as _, TestAppContext, test::TestWindowExt};
use pdfcraft_engine::{Edit, Session, optimize, pdfa};
use pdfcraft_render::{PageRenderer, RenderConfig, text::TextFilter};

use super::{Dialog, export};
use crate::workspace::tests::{open, update};

pub(in crate::workspace) fn source(dir: &Path, name: &str, text: &str) -> (PathBuf, Arc<Vec<u8>>) {
    let path = dir.join(name);
    let bytes = Session::new().create_from_text(name, text).unwrap();
    fs::write(&path, bytes.as_slice()).unwrap();
    (path, bytes)
}

pub(in crate::workspace) fn page_text(renderer: &mut PageRenderer, page: usize) -> String {
    renderer
        .filtered_text(page, TextFilter::default())
        .unwrap()
        .plain_text()
}

#[test]
fn optimization_reduces_the_copy_and_keeps_text_selectable() {
    let text = "Selectable evidence";
    let clean = Session::new().create_from_text("Evidence", text).unwrap();
    // A large comment between the xref and startxref adds size without
    // invalidating any offsets in the original file.
    let marker = b"startxref";
    let at = clean
        .windows(marker.len())
        .rposition(|bytes| bytes == marker)
        .unwrap();
    let padding = format!("%{}\n", "padding ".repeat(128 * 1024));
    let bytes = Arc::new([&clean[..at], padding.as_bytes(), &clean[at..]].concat());
    let mut session = Session::new();
    let id = session
        .open("Evidence.pdf", None, bytes.clone(), None)
        .unwrap();
    let job = session
        .optimize_job(id, &optimize::Settings::default(), &[])
        .unwrap();
    let result = export::reduce(job, bytes.len(), None, 1).unwrap();
    let reduced = result.bytes.unwrap();
    assert!(reduced.len() < bytes.len());
    let mut renderer = PageRenderer::new(reduced, RenderConfig::default());
    assert_eq!(page_text(&mut renderer, 0).trim(), text);
    assert!(!session.get(id).unwrap().dirty);
    assert_eq!(session.get(id).unwrap().saved_bytes(), bytes);
}

#[test]
fn pdfa_reports_unembedded_fonts_and_checks_the_serialized_copy() {
    let session = Session::new();
    let text = session
        .create_from_text("Evidence", "Evidence contents")
        .unwrap();
    let result = export::archival(text.clone(), None, 1).unwrap();
    assert!(result.bytes.is_none());
    assert!(
        result
            .issues
            .iter()
            .any(|issue| issue.clause == "6.2.11.4" && issue.message.contains("Helvetica"))
    );
    assert_eq!(
        pdfa::declared(&pdfcraft_cos::Document::open(text).unwrap()).pdfa,
        None
    );

    let blank = session.create_blank(612., 792., 1).unwrap();
    let result = export::archival(blank, None, 1).unwrap();
    assert!(result.issues.is_empty(), "{:?}", result.issues);
    let reopened = pdfcraft_cos::Document::open(result.bytes.unwrap()).unwrap();
    assert_eq!(pdfa::declared(&reopened).pdfa, Some((2, "B".into())));
    assert!(pdfa::verify(&reopened, pdfa::Level::A2b).is_empty());
}

#[gpui_kit::test]
fn filing_profile_refuses_an_oversize_page_before_the_save_picker(cx: &mut TestAppContext) {
    let source = Session::new().create_blank(612., 1008., 1).unwrap();
    let result = export::archival(source, None, 1).unwrap();
    assert!(result.issues.is_empty());
    assert_eq!(result.filing_issues, [export::FilingIssue::Page(0)]);
    assert!(result.can_save(false));
    assert!(!result.can_save(true));

    let workspace = open(cx);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.show_dialog(
                Dialog::Export {
                    kind: export::Export::PdfA,
                    source: "Legal.pdf".into(),
                    result: Some(result),
                    filing: true,
                },
                window,
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("pdf-dialog-save").is_none());
    })
    .unwrap();
}

#[cfg(unix)]
#[gpui_kit::test]
fn denied_copy_write_keeps_os_detail_out_of_the_summary(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let protected = dir.path().join("protected");
    fs::create_dir(&protected).unwrap();
    let directory = fs::File::open(&protected).unwrap();
    directory
        .set_permissions(fs::Permissions::from_mode(0o500))
        .unwrap();
    let path = protected.join("Copy.pdf");
    let workspace = open(cx);
    let result = cx.update_window(cx.windows()[0], |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.write_export(path.clone(), &[], b"copy", window, cx);
        });
    });
    directory
        .set_permissions(fs::Permissions::from_mode(0o700))
        .unwrap();
    result.unwrap();
    assert!(!path.exists());
    cx.update(|cx| {
        let diagnostic = workspace.read(cx).dialogs.error.as_ref().unwrap();
        assert_eq!(diagnostic.key, "pdf-copy-write-error");
        assert_eq!(diagnostic.args.get("name"), Some(&"Copy.pdf".into()));
        let os_error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(
            diagnostic
                .detail()
                .to_lowercase()
                .contains(&os_error.to_string().to_lowercase())
        );
        assert!(!diagnostic.summary().contains(diagnostic.detail()));
    });
}

pub(in crate::workspace) fn synthetic_scan() -> Vec<u8> {
    const WIDTH: u32 = 120;
    const HEIGHT: u32 = 156;
    const SIZE: u32 = WIDTH * HEIGHT * 3;
    let mut bmp = Vec::new();
    bmp.extend(b"BM");
    bmp.extend((54 + SIZE).to_le_bytes());
    bmp.extend([0; 4]);
    bmp.extend(54_u32.to_le_bytes());
    bmp.extend(40_u32.to_le_bytes());
    bmp.extend(WIDTH.to_le_bytes());
    bmp.extend(HEIGHT.to_le_bytes());
    bmp.extend(1_u16.to_le_bytes());
    bmp.extend(24_u16.to_le_bytes());
    bmp.extend([0; 4]);
    bmp.extend(SIZE.to_le_bytes());
    bmp.extend([0; 16]);
    for y in (0..HEIGHT).rev() {
        for x in 0..WIDTH {
            let ink = (22..126).contains(&y) && y % 8 < 2 && x >= 18 && x < 97 - (y % 3) * 9;
            bmp.extend([if ink { 32 } else { 243 }; 3]);
        }
    }
    bmp
}

#[gpui_kit::test]
fn protected_edit_and_unsupported_image_use_structured_diagnostics(cx: &mut TestAppContext) {
    use pdfcraft_engine::{Edit, ImageEdit, Protection};

    let dir = tempfile::tempdir().unwrap();
    let protected = dir.path().join("Protected.pdf");
    let scan = dir.path().join("Scan.pdf");
    let mut session = Session::new();
    let bytes = session.create_blank(612., 792., 1).unwrap();
    let id = session.open("Protected.pdf", None, bytes, None).unwrap();
    session
        .apply(
            id,
            Edit::Protect(Protection {
                permissions_password: Some("example".into()),
                ..Protection::default()
            }),
        )
        .unwrap();
    fs::write(&protected, session.save_bytes(id).unwrap().as_slice()).unwrap();
    let bytes = session
        .create_from_images(&[("Scan.bmp".into(), synthetic_scan())])
        .unwrap();
    fs::write(&scan, bytes.as_slice()).unwrap();

    let entity = open(cx);
    cx.update(|cx| {
        entity.update(cx, |workspace, cx| {
            workspace.open_path(protected.clone(), cx);
            let id = workspace.active.unwrap();
            let saved = workspace.session.save_bytes(id).unwrap();
            assert!(!workspace.apply_edit(
                id,
                Edit::RotatePages {
                    pages: vec![0],
                    degrees: 90,
                },
                0,
                cx
            ));
            let diagnostic = workspace.status_diagnostic().unwrap();
            assert_eq!(diagnostic.key, "pdf-edit-protected");
            assert_eq!(diagnostic.args.get("name"), Some(&"Protected.pdf".into()));
            assert!(diagnostic.detail().contains("owner password"));
            assert_eq!(workspace.session.save_bytes(id).unwrap(), saved);
            assert!(workspace.session.get(id).unwrap().undo_label().is_none());

            workspace.open_path(scan.clone(), cx);
            let id = workspace.active.unwrap();
            assert!(!workspace.apply_edit(
                id,
                Edit::EditPageImage {
                    page: 0,
                    index: 0,
                    change: ImageEdit::Replace {
                        name: "Unsupported.xyz".into(),
                        bytes: Arc::new(b"unsupported".to_vec()),
                    },
                },
                0,
                cx
            ));
            let diagnostic = workspace.status_diagnostic().unwrap();
            assert_eq!(diagnostic.key, "pdf-edit-image-unreadable");
            assert_eq!(diagnostic.args.get("name"), Some(&"Unsupported.xyz".into()));
            assert_eq!(diagnostic.args.get("page"), Some(&1.into()));
            assert!(diagnostic.detail().contains("PNG"));
            assert_eq!(workspace.session.save_bytes(id).unwrap(), bytes);
            assert!(workspace.session.get(id).unwrap().undo_label().is_none());
        });
    });
}

#[gpui_kit::test]
fn pages_are_cropped_resized_and_replaced_in_one_step_each(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (new, _) = source(dir.path(), "New.pdf", "New contents");
    let (path, _) = source(dir.path(), "Both.pdf", "Page one\u{c}Page two");
    let workspace = open(cx);
    let window = cx.windows()[0];
    update(cx, &workspace, |workspace, cx| {
        workspace.open_path(path, cx)
    });
    cx.run_until_parked();
    let id = cx.read(|cx| workspace.read(cx).active.unwrap());
    let click = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let sizes = |cx: &TestAppContext| -> Vec<[f32; 2]> {
        cx.read(|cx| {
            let pages = &workspace.read(cx).session.get(id).unwrap().info.pages;
            let size = |page: &pdfcraft_render::PageInfo| [page.width, page.height];
            pages.iter().map(size).collect()
        })
    };
    let undo = |cx: &mut TestAppContext| {
        update(cx, &workspace, |workspace, cx| {
            workspace.undo_redo(false, cx)
        });
    };
    // A turned page is cut on the sides that one sees.
    update(cx, &workspace, |workspace, cx| {
        let pages = vec![1];
        workspace.apply_edit(id, Edit::RotatePages { pages, degrees: 90 }, 0, cx);
    });
    let before = sizes(cx);
    assert!(before[1][0] > before[1][1]);
    click(cx, "pdf::OrganizeRibbon");
    click(cx, "pdf::CropPages");
    click(cx, "pages-all");
    cx.update_window(window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            let Some(Dialog::Crop(crop)) = &workspace.dialogs.dialog else {
                panic!("no dialog to crop");
            };
            crop.type_margins(["1 in", "0", "0", "0.5 in"], window, cx);
        });
    })
    .unwrap();
    click(cx, "pdf-dialog-save");
    for (before, after) in before.iter().zip(sizes(cx)) {
        assert!((before[0] - after[0] - 72.).abs() < 0.1, "{after:?}");
        assert!((before[1] - after[1] - 36.).abs() < 0.1, "{after:?}");
    }
    let origin = cx.read(|cx| {
        let page = &workspace.read(cx).session.get(id).unwrap().info.pages[1];
        page.crop
    });
    assert!((origin[1] - 72.).abs() < 0.1 || (origin[3] - before[1][0] + 72.).abs() < 0.1);
    undo(cx);
    assert_eq!(sizes(cx), before);

    click(cx, "pdf::ResizePages");
    click(cx, "pages-all");
    click(cx, "pdf-dialog-save");
    let a4 = |size: [f32; 2]| (size[0].min(size[1]) - 595.28).abs() < 0.1;
    assert!(sizes(cx).into_iter().all(a4));
    assert!(sizes(cx)[1][0] > sizes(cx)[1][1]);
    undo(cx);
    assert_eq!(sizes(cx), before);

    // As many pages as are selected: nothing more to ask.
    click(cx, "pdf::ReplacePages");
    cx.simulate_path_prompt_response(|_| Some(vec![new.clone()]));
    cx.run_until_parked();
    let bytes = cx.read(|cx| {
        let workspace = workspace.read(cx);
        assert!(workspace.dialogs.dialog.is_none());
        workspace.session.save_bytes(id).unwrap()
    });
    let mut reader = PageRenderer::new(bytes, RenderConfig::default());
    let texts = [0, 1].map(|page| page_text(&mut reader, page));
    let replaced = texts.iter().filter(|text| text.contains("New contents"));
    assert_eq!(replaced.count(), 1, "{texts:?}");
}
