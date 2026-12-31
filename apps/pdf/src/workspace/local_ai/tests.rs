use gpui_kit::{AppContext as _, TestAppContext, Window};
use pdfcraft_engine::Session;
use shell::local_ai::{Action, Panel};

use super::{PageRenderer, Workspace, read_selection, text_request};
use crate::{
    reader::{TextPoint, TextSelection},
    workspace::tests::open,
};

fn selection(first: usize, last: usize) -> TextSelection {
    TextSelection::new(
        TextPoint {
            page: 0,
            glyph: first,
        },
        TextPoint {
            page: 0,
            glyph: last,
        },
    )
}

#[gpui_kit::test]
fn accepts_an_editable_pdf_selection_and_undoes_the_exact_bytes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Payment.pdf");
    let bytes = Session::new()
        .create_from_text("Payment", "The buyer shall remit USD 125.00.")
        .unwrap();
    std::fs::write(&path, bytes.as_slice()).unwrap();
    let workspace = open(cx);
    let window = cx.windows()[0];
    let update =
        |cx: &mut TestAppContext,
         f: fn(&mut Workspace, &mut Window, &mut gpui_kit::Context<Workspace>)| {
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |workspace, cx| f(workspace, window, cx))
            })
            .unwrap();
        };
    cx.update(|cx| workspace.update(cx, |workspace, cx| workspace.open_path(path, cx)));
    let (id, selected) = cx.read(|cx| {
        let workspace = workspace.read(cx);
        let id = workspace.active.unwrap();
        let doc = workspace.session.get(id).unwrap();
        let text = PageRenderer::new(
            doc.display.clone(),
            workspace.session.render_config(id).unwrap(),
        )
        .render(text_request(0))
        .text
        .unwrap();
        let found = text.find("shall remit").pop().unwrap();
        (id, selection(found.start, found.end - 1))
    });
    cx.update_window(window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace
                .documents
                .get_id(id)
                .unwrap()
                .reader
                .select_text(selected);
            workspace.open_local_ai(Action::Rewrite, Panel::new(Action::Rewrite), window, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    update(cx, |workspace, window, cx| {
        assert!(workspace.local_ai.as_ref().unwrap().edit.is_some());
        assert_eq!(
            workspace.active_text_selection(),
            Some((
                workspace.active.unwrap(),
                workspace.local_ai.as_ref().unwrap().target.selection
            ))
        );
        workspace.accept_local_ai("must pay", window, cx);
    });
    let applied = cx.read(|cx| {
        let workspace = workspace.read(cx);
        let doc = workspace.session.get(id).unwrap();
        assert!(workspace.active_text_selection().is_none());
        let shown = PageRenderer::new(
            doc.display.clone(),
            workspace.session.render_config(id).unwrap(),
        )
        .render(text_request(0))
        .text
        .unwrap();
        assert!(
            shown
                .plain_text()
                .contains("The buyer must pay USD 125.00.")
        );
        doc.display.clone()
    });
    assert_ne!(applied.as_slice(), bytes.as_slice());
    update(cx, |workspace, _, cx| workspace.undo_redo(false, cx));
    cx.read(|cx| {
        let workspace = workspace.read(cx);
        assert!(workspace.active_text_selection().is_none());
        let doc = workspace.session.get(id).unwrap();
        assert_eq!(doc.display.as_slice(), bytes.as_slice());
        assert!(doc.undo_label().is_none());
    });
    update(cx, |workspace, _, cx| workspace.undo_redo(true, cx));
    cx.read(|cx| {
        let workspace = workspace.read(cx);
        assert!(workspace.active_text_selection().is_none());
        assert_eq!(
            workspace.session.get(id).unwrap().display.as_slice(),
            applied.as_slice()
        );
    });
}

#[test]
fn ambiguous_pdf_selection_is_copy_only() {
    let mut session = Session::new();
    let bytes = session
        .create_from_text("Payment", "Two clauses: pay, then pay.")
        .unwrap();
    let id = session
        .open("Payment.pdf", None, bytes.clone(), None)
        .unwrap();
    let mut renderer = PageRenderer::new(bytes, session.render_config(id).unwrap());
    let text = renderer.render(text_request(0)).text.unwrap();
    let second = text.find("pay").pop().unwrap();
    let (source, edit) =
        read_selection(selection(second.start, second.end - 1), &mut renderer, true).unwrap();
    assert_eq!(source, "pay");
    assert!(edit.is_none());
}
