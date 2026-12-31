use gpui_kit::{AppContext as _, TestAppContext, test::TestWindowExt};
use pdfcraft_engine::{Edit, Protection, Session};

use crate::{
    reader::PageMode,
    workspace::{CopyPdfText, tests::open},
};

const PAGES: &[u8] = include_bytes!("../../../tests/fixtures/reader-accessibility.pdf");

#[gpui_kit::test]
fn page_controls_reach_individual_pages_and_return_reader_focus(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Pages.pdf");
    std::fs::write(&path, PAGES).unwrap();
    let workspace = open(cx);
    workspace.update(cx, |workspace, cx| workspace.open_path(path, cx));
    let window = cx.windows()[0];
    cx.update_window(window, |_, window, cx| {
        for mode in [PageMode::Continuous, PageMode::Single, PageMode::TwoPages] {
            workspace.update(cx, |workspace, cx| {
                let id = workspace.active.unwrap();
                let reader = &mut workspace
                    .documents
                    .iter_mut()
                    .find(|tab| tab.id == id)
                    .unwrap()
                    .reader;
                reader.set_mode(mode);
                reader.go_to(0);
                cx.notify();
            });
            window.render_frame(cx);
            window.render_frame(cx);
            assert_eq!(window.find("pdf-previous-page").disabled(), Some(true));
            window.click("pdf-next-page", cx);
            window.render_frame(cx);
            assert!(workspace.read(cx).focus.is_focused(window));
            assert!(window.is_action_available(&CopyPdfText, cx));
            assert_eq!(workspace.read(cx).current_page(), Some(1));
            window.click("pdf-next-page", cx);
            window.render_frame(cx);
            assert_eq!(workspace.read(cx).current_page(), Some(2));
        }
        window.click("pdf-page-jump", cx);
        window.render_frame(cx);
        assert!(
            workspace
                .read(cx)
                .page_jump
                .as_ref()
                .unwrap()
                .focused(window, cx)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn restricted_document_disables_copy_but_keeps_reader_navigation(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Restricted.pdf");
    let mut session = Session::new();
    let id = session
        .open("Reader.pdf", None, PAGES.to_vec().into(), None)
        .unwrap();
    session
        .apply(
            id,
            Edit::Protect(Protection {
                permissions_password: Some("fixture-owner".into()),
                ..Protection::default()
            }),
        )
        .unwrap();
    std::fs::write(&path, session.save_bytes(id).unwrap().as_slice()).unwrap();
    let workspace = open(cx);
    workspace.update(cx, |workspace, cx| workspace.open_path(path, cx));
    let window = cx.windows()[0];
    cx.update_window(window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| workspace.focus_reader(window, cx));
        window.render_frame(cx);
        window.render_frame(cx);
        let reader = workspace.read(cx);
        let doc = reader.session.get(reader.active.unwrap()).unwrap();
        assert!(!doc.allows_copying());
        assert!(!window.is_action_available(&CopyPdfText, cx));
        window.click("pdf-next-page", cx);
        window.render_frame(cx);
        assert_eq!(workspace.read(cx).current_page(), Some(1));
    })
    .unwrap();
}
