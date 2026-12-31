use gpui_kit::{
    App, AppContext as _, Context, CursorStyle, Entity, KeyDownEvent, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point,
    ScrollDelta, ScrollEvent, TestAppContext, Window, point, px,
    test::{ClickOptions, TestWindowExt},
};
use pdfcraft_engine::{Markup, Session};
use pdfcraft_render::{PageRenderer, PageText};
use std::sync::Arc;

use super::{super::find::Scope, Panel, Workspace, blank, open, open_panel};
use crate::tool::{CommentTool, Tool};

const PAGE: (&str, usize) = ("pdf-page", 0);

fn fixture(
    cx: &mut TestAppContext,
    bytes: &Arc<Vec<u8>>,
) -> (Entity<Workspace>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Interaction.pdf");
    std::fs::write(&path, bytes.as_slice()).unwrap();
    let workspace = open(cx);
    cx.update(|cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.session = Session::new().with_clock(|| 1_700_000_000);
            workspace.open_path(path, cx);
        });
    });
    open_comment_ribbon(cx);
    cx.update(|cx| settle_page_text(&workspace, cx));
    (workspace, dir)
}

fn assert_tool(workspace: &Workspace, tool: Tool, cursor: CursorStyle, locked: bool) {
    assert_eq!(workspace.tool, tool);
    assert_eq!(workspace.tool.cursor(), cursor);
    assert_eq!(workspace.tool_locked, locked);
}

fn pointer(window: &mut Window, cx: &mut App, at: Point<Pixels>, event: &str) {
    let modifiers = Modifiers::none();
    let button = MouseButton::Left;
    let input = match event {
        "down" => PlatformInput::MouseDown(MouseDownEvent {
            button,
            position: at,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        "move" => PlatformInput::MouseMove(MouseMoveEvent {
            position: at,
            pressed_button: Some(button),
            modifiers,
        }),
        "up" => PlatformInput::MouseUp(MouseUpEvent {
            button,
            position: at,
            modifiers,
            click_count: 1,
        }),
        _ => unreachable!(),
    };
    window.dispatch_event(input, cx);
}

fn escape(window: &mut Window, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse("escape").unwrap(),
            is_held: false,
            prefer_character_input: false,
        }),
        cx,
    );
}

pub(super) fn open_comment_ribbon(cx: &mut TestAppContext) {
    let window = cx.windows()[0];
    cx.simulate_window_resize(window, gpui_kit::size(px(1600.), px(840.)));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("pdf::CommentRibbon", cx);
    })
    .unwrap();
}

pub(super) fn choose_comment_menu(cx: &mut TestAppContext, menu: &'static str, command: &str) {
    let window = cx.windows()[0];
    cx.update_window(window, |_, window, cx| window.click(menu, cx))
        .unwrap();
    // Return to the app between events so the menu can finish dismissing.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let mut popup = window.within("popup-menu");
        let item = popup.find_by_label(&crate::l10n::tr(command));
        popup.click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
}

fn doc(workspace: &Workspace) -> &pdfcraft_engine::Document {
    workspace.session.get(workspace.active.unwrap()).unwrap()
}

fn restore_bytes(
    workspace: &mut Workspace,
    original: &Arc<Vec<u8>>,
    edit: &Arc<Vec<u8>>,
    cx: &mut Context<Workspace>,
) {
    workspace.undo_redo(false, cx);
    let id = workspace.active.unwrap();
    assert_eq!(workspace.session.save_bytes(id).unwrap(), *original);
    workspace.undo_redo(true, cx);
    assert_eq!(workspace.session.save_bytes(id).unwrap(), *edit);
}

#[gpui_kit::test]
fn note_places_types_commits_reopens_and_locks(cx: &mut TestAppContext) {
    let original = blank();
    let (workspace, _temp) = fixture(cx, &original);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        window.render_frame(cx);
        open_panel(Panel::Comments, window, cx);
        window.render_frame(cx);
        window.click("add-pdf-note", cx);
        assert_tool(
            workspace.read(cx),
            Tool::Comment(CommentTool::Note),
            CursorStyle::Crosshair,
            false,
        );
        window.render_frame(cx);
        let at = window.find(PAGE).bounds().origin + point(px(105.), px(90.));
        pointer(window, cx, at, "down");
        assert!(doc(workspace.read(cx)).undo_label().is_none());
        pointer(window, cx, at, "up");
        window.render_frame(cx);
        assert!(workspace.read(cx).comments.composer_focused(window, cx));
        let note = window.find("note-popover");
        assert_eq!(note.role(), Some(gpui_kit::Role::Group));
        let popover = note.bounds();
        assert!(popover.left() > at.x);
        assert!(window.find(PAGE).bounds().intersects(&popover));
        assert!(window.try_find("comment-select-pending-note").is_some());
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
        window.input("Check this clause", cx);
        assert!(doc(workspace.read(cx)).undo_label().is_none());
        window.click_at(PAGE, point(px(35.), px(45.)), cx);
        window.render_frame(cx);
        assert!(window.try_find("note-popover").is_none());
        assert!(window.try_find("comment-select-pending-note").is_none());
        let note = &doc(workspace.read(cx)).info.annotations[0];
        assert_eq!(note.subtype, "Text");
        assert_eq!(note.contents.as_deref(), Some("Check this clause"));
        let comments = window.find("right-sidebar");
        assert_eq!(comments.label(), Some("Comments"));
        let row = window.find("comment-select-0:0");
        assert_eq!(row.role(), Some(gpui_kit::Role::ListItem));
        assert_eq!(row.label(), Some("Check this clause"));
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
        let saved = workspace
            .read(cx)
            .session
            .save_bytes(doc(workspace.read(cx)).id)
            .unwrap();
        assert!(saved.starts_with(&original));
        let mut reopened = Session::new();
        let id = reopened
            .open("Saved note", None, saved.clone(), None)
            .unwrap();
        assert_eq!(
            reopened.get(id).unwrap().info.annotations[0]
                .contents
                .as_deref(),
            Some("Check this clause")
        );
        workspace.update(cx, |workspace, cx| {
            restore_bytes(workspace, &original, &saved, cx)
        });
        window.render_frame(cx);
        window.click_with_options(
            PAGE,
            ClickOptions::new()
                .with_count(2)
                .with_offset(point(px(110.), px(94.))),
            cx,
        );
        window.render_frame(cx);
        assert!(workspace.read(cx).comments.composer_focused(window, cx));
        assert!(window.try_find("note-popover").is_some());
        assert!(window.try_find("comment-select-0:0").is_some());
        escape(window, cx);
        assert_eq!(
            workspace
                .read(cx)
                .session
                .save_bytes(doc(workspace.read(cx)).id)
                .unwrap(),
            saved
        );
        window.render_frame(cx);
        window.click_with_options("add-pdf-note", ClickOptions::new().with_count(2), cx);
        assert_tool(
            workspace.read(cx),
            Tool::Comment(CommentTool::Note),
            CursorStyle::Crosshair,
            true,
        );
        window.render_frame(cx);
        window.click_at(PAGE, point(px(175.), px(80.)), cx);
        window.render_frame(cx);
        assert!(workspace.read(cx).comments.composer_focused(window, cx));
        assert_tool(
            workspace.read(cx),
            Tool::Comment(CommentTool::Note),
            CursorStyle::Crosshair,
            true,
        );
        escape(window, cx);
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
        assert_eq!(
            workspace
                .read(cx)
                .session
                .save_bytes(doc(workspace.read(cx)).id)
                .unwrap(),
            saved
        );
        window.render_frame(cx);
        window.click("add-pdf-note", cx);
        window.render_frame(cx);
        escape(window, cx);
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
    })
    .unwrap();
}

#[gpui_kit::test]
fn note_popover_posts_and_cancels_without_an_inline_panel_composer(cx: &mut TestAppContext) {
    let original = blank();
    let (workspace, _temp) = fixture(cx, &original);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        window.render_frame(cx);
        for button in ["comment-cancel", "comment-post"] {
            window.click("add-pdf-note", cx);
            window.render_frame(cx);
            window.click_at(PAGE, point(px(105.), px(90.)), cx);
            window.render_frame(cx);
            assert!(workspace.read(cx).comments.composer_focused(window, cx));
            assert!(window.try_find("comment-select-pending-note").is_some());
            assert!(window.try_find("pdf-add-note").is_none());
            assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
            window.input("Check the definition", cx);
            let mut popover = window.within("note-popover");
            popover.click(button, cx);
            window.render_frame(cx);
            assert!(window.try_find("note-popover").is_none());
            assert!(window.try_find("comment-select-pending-note").is_none());
            assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
            if button == "comment-cancel" {
                assert!(doc(workspace.read(cx)).info.annotations.is_empty());
                assert_eq!(
                    workspace
                        .read(cx)
                        .session
                        .save_bytes(doc(workspace.read(cx)).id)
                        .unwrap(),
                    original
                );
            }
        }
        let doc = doc(workspace.read(cx));
        assert_eq!(doc.undo_depth(), 1);
        assert_eq!(
            doc.info.annotations[0].contents.as_deref(),
            Some("Check the definition")
        );
        let saved = workspace.read(cx).session.save_bytes(doc.id).unwrap();
        workspace.update(cx, |workspace, cx| {
            restore_bytes(workspace, &original, &saved, cx)
        });
    })
    .unwrap();
}

fn load_text(workspace: &Entity<Workspace>, cx: &mut App) -> Arc<PageText> {
    workspace.update(cx, |workspace, _| read_page_text(workspace, 0))
}

/// Give every page the text the renderer reads for it in the background.
/// Arriving between a test's pointer events, that text can bring the scan
/// banner, which moves the page under the pointer.
pub(super) fn settle_page_text(workspace: &Entity<Workspace>, cx: &mut App) {
    workspace.update(cx, |workspace, cx| {
        for page in 0..doc(workspace).info.pages.len() {
            read_page_text(workspace, page);
        }
        cx.notify();
    });
}

fn read_page_text(workspace: &mut Workspace, page: usize) -> Arc<PageText> {
    let doc = doc(workspace);
    let mut renderer = PageRenderer::new(
        doc.display.clone(),
        workspace.session.render_config(doc.id).unwrap(),
    );
    let text = renderer
        .render(crate::reader::text_request(page))
        .text
        .unwrap();
    workspace.page_cache.set_test_text(page, text.clone());
    text
}

fn center(
    window: &mut Window,
    workspace: &Workspace,
    text: &PageText,
    index: usize,
) -> Point<Pixels> {
    let [x0, y0, x1, y1] = text.glyphs[index].rect;
    let page = window.find(PAGE).bounds();
    let info = &doc(workspace).info.pages[0];
    page.origin
        + point(
            page.size.width * ((x0 + x1) / (2. * info.width)),
            page.size.height * ((y0 + y1) / (2. * info.height)),
        )
}

#[gpui_kit::test]
fn markup_uses_the_same_glyph_ranges_for_drag_ribbon_and_mini_toolbar(cx: &mut TestAppContext) {
    let original = Session::new()
        .create_from_text("Draft", "A first line of text\nA second line of text")
        .unwrap();
    let (workspace, _temp) = fixture(cx, &original);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        window.render_frame(cx);
        open_panel(Panel::Comments, window, cx);
        window.render_frame(cx);
        for (command, kind, subtype) in [
            ("highlight-text", Markup::Highlight, "Highlight"),
            ("comment-underline-text", Markup::Underline, "Underline"),
            ("comment-strike-text", Markup::StrikeOut, "StrikeOut"),
        ] {
            window.click(command, cx);
            let tool = Tool::Comment(CommentTool::Markup(kind));
            assert_tool(workspace.read(cx), tool, CursorStyle::IBeam, false);
            window.render_frame(cx);
            let text = load_text(&workspace, cx);
            window.render_frame(cx);
            let first = text.find("first").remove(0).start;
            let last = text.find("second").remove(0).end - 1;
            let start = center(window, workspace.read(cx), &text, first);
            let end = center(window, workspace.read(cx), &text, last);
            pointer(window, cx, start, "down");
            assert!(workspace.read(cx).active_text_selection().is_none());
            pointer(window, cx, end, "move");
            let selection = workspace.read(cx).active_text_selection().unwrap().1;
            assert_eq!(selection.glyphs(0, &text), first..last + 1);
            assert!(doc(workspace.read(cx)).undo_label().is_none());
            assert!(doc(workspace.read(cx)).info.annotations.is_empty());
            pointer(window, cx, end, "up");
            window.render_frame(cx);
            assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
            let doc = doc(workspace.read(cx));
            assert!(doc.undo_label().is_some());
            let annotation = &doc.info.annotations[0];
            assert_eq!(annotation.subtype, subtype);
            let expected: Vec<_> = text
                .line_rects(first..last + 1)
                .into_iter()
                .map(|r| doc.info.pages[0].view_rect_to_quad(r))
                .collect();
            assert_eq!(annotation.quads.len(), 2);
            for (actual, expected) in annotation.quads.iter().zip(expected) {
                for (a, b) in actual.iter().zip(expected) {
                    assert!((*a - b as f32).abs() < 0.01);
                }
            }
            let saved = workspace.read(cx).session.save_bytes(doc.id).unwrap();
            assert!(saved.starts_with(&original));
            workspace.update(cx, |workspace, cx| {
                restore_bytes(workspace, &original, &saved, cx);
                workspace.undo_redo(false, cx);
            });
            window.render_frame(cx);
        }
        let text = load_text(&workspace, cx);
        window.render_frame(cx);
        let words = text.find("first line").remove(0);
        let start = center(window, workspace.read(cx), &text, words.start);
        let end = center(window, workspace.read(cx), &text, words.end - 1);
        for command in ["highlight-text", "selection-highlight"] {
            window.drag(start, end, cx);
            window.render_frame(cx);
            for control in [
                "selection-highlight",
                "selection-underline",
                "selection-strike",
                "selection-comment",
                "selection-copy",
                "selection-summarise",
                "selection-rewrite",
            ] {
                assert!(window.try_find(control).is_some());
            }
            window.click(command, cx);
            assert_eq!(doc(workspace.read(cx)).info.annotations[0].quads.len(), 1);
            let saved = workspace
                .read(cx)
                .session
                .save_bytes(doc(workspace.read(cx)).id)
                .unwrap();
            let mut session = Session::new();
            let reopened = session.open("Reopened", None, saved, None).unwrap();
            assert_eq!(
                session.get(reopened).unwrap().info.annotations[0].subtype,
                "Highlight"
            );
            workspace.update(cx, |workspace, cx| workspace.undo_redo(false, cx));
            window.render_frame(cx);
            load_text(&workspace, cx);
            window.render_frame(cx);
        }
        window.drag(start, end, cx);
        window.render_frame(cx);
        window.click("selection-comment", cx);
        window.render_frame(cx);
        assert!(workspace.read(cx).comments.composer_focused(window, cx));
        window.input("Source?", cx);
        escape(window, cx);
        assert_eq!(doc(workspace.read(cx)).undo_depth(), 1);
        assert_eq!(
            doc(workspace.read(cx)).info.annotations[0]
                .contents
                .as_deref(),
            Some("Source?")
        );
        let saved = workspace
            .read(cx)
            .session
            .save_bytes(doc(workspace.read(cx)).id)
            .unwrap();
        workspace.update(cx, |workspace, cx| {
            restore_bytes(workspace, &original, &saved, cx)
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn scan_explains_markup_and_gives_an_ocr_action(cx: &mut TestAppContext) {
    let mut source = Session::new();
    let id = source.open("Scan.pdf", None, blank(), None).unwrap();
    let image = include_bytes!("../../../tests/fixtures/picture.png");
    source
        .apply(
            id,
            pdfcraft_engine::Edit::AddImage {
                page: 0,
                rect: Some([24., 24., 570., 760.]),
                name: "Scanned page.png".into(),
                bytes: Arc::new(image.to_vec()),
            },
        )
        .unwrap();
    let original = source.save_bytes(id).unwrap();
    let (workspace, _temp) = fixture(cx, &original);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        window.render_frame(cx);
        load_text(&workspace, cx);
        open_panel(Panel::Comments, window, cx);
        window.render_frame(cx);
        window.click("highlight-text", cx);
        window.render_frame(cx);
        let page = window.find(PAGE).bounds().origin;
        window.drag(
            page + point(px(50.), px(55.)),
            page + point(px(120.), px(60.)),
            cx,
        );
        window.render_frame(cx);
        assert!(window.try_find("pdf-ocr-start").is_some());
        assert_eq!(
            workspace.read(cx).status.as_deref(),
            Some(crate::l10n::tr("pdf-markup-make-searchable").as_ref())
        );
        assert!(doc(workspace.read(cx)).undo_label().is_none());
        assert_eq!(
            workspace
                .read(cx)
                .session
                .save_bytes(doc(workspace.read(cx)).id)
                .unwrap(),
            original
        );
        escape(window, cx);
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
    })
    .unwrap();
}

#[gpui_kit::test]
fn shape_drag_cancel_then_move_resize_nudge_and_delete_are_single_edits(cx: &mut TestAppContext) {
    let original = blank();
    let (workspace, _temp) = fixture(cx, &original);
    let handle = cx.windows()[0];
    cx.update_window(handle, |_, window, cx| {
        open_panel(Panel::Comments, window, cx)
    })
    .unwrap();
    choose_comment_menu(cx, "comment-shapes", "draw-rectangle");
    choose_comment_menu(cx, "comment-shapes", "comment-keep-tool-active");
    cx.update_window(handle, |_, window, cx| {
        assert_tool(
            workspace.read(cx),
            Tool::Comment(CommentTool::Rectangle),
            CursorStyle::Crosshair,
            true,
        );
        window.render_frame(cx);
        assert_eq!(window.find("comment-shapes").checked(), Some(true));
        escape(window, cx);
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
    })
    .unwrap();

    choose_comment_menu(cx, "comment-shapes", "draw-rectangle");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let origin = window.find(PAGE).bounds().origin;
        let start = origin + point(px(40.), px(50.));
        let end = origin + point(px(160.), px(110.));
        pointer(window, cx, start, "down");
        pointer(window, cx, end, "move");
        window.render_frame(cx);
        escape(window, cx);
        pointer(window, cx, end, "up");
        assert!(doc(workspace.read(cx)).undo_label().is_none());
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
    })
    .unwrap();

    choose_comment_menu(cx, "comment-shapes", "draw-rectangle");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let origin = window.find(PAGE).bounds().origin;
        window.drag(
            origin + point(px(40.), px(50.)),
            origin + point(px(160.), px(110.)),
            cx,
        );
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
        window.render_frame(cx);
        let rect = doc(workspace.read(cx)).info.annotations[0].rect;
        window.click_at(PAGE, point(px(90.), px(75.)), cx);
        window.render_frame(cx);
        let selected = workspace.read(cx);
        assert!(selected.selected_comment(doc(selected)).is_some());
        assert!(window.try_find(("pdf-comment-handle", 3_usize)).is_some());
        // The scan banner can move the page when an edit invalidates cached text.
        let center = window.find(PAGE).bounds().origin + point(px(90.), px(75.));
        window.drag(center, center + point(px(25.), px(30.)), cx);
        window.render_frame(cx);
        let moved = doc(workspace.read(cx)).info.annotations[0].rect;
        assert_ne!(moved, rect);
        let handle = window
            .find(("pdf-comment-handle", 3_usize))
            .bounds()
            .center();
        window.drag(handle, handle + point(px(31.), px(22.)), cx);
        let resized = doc(workspace.read(cx)).info.annotations[0].rect;
        assert_ne!(resized, moved);
        window.render_frame(cx);
        window.press("right", cx);
        let nudged = doc(workspace.read(cx)).info.annotations[0].rect;
        assert_ne!(nudged, resized);
        window.press("backspace", cx);
        assert!(doc(workspace.read(cx)).info.annotations.is_empty());
        workspace.update(cx, |workspace, cx| {
            for expected in [nudged, resized, moved, rect] {
                workspace.undo_redo(false, cx);
                assert_eq!(doc(workspace).info.annotations[0].rect, expected);
            }
            workspace.undo_redo(false, cx);
            assert_eq!(
                workspace.session.save_bytes(doc(workspace).id).unwrap(),
                original
            );
            for expected in [rect, moved, resized, nudged] {
                workspace.undo_redo(true, cx);
                assert_eq!(doc(workspace).info.annotations[0].rect, expected);
            }
            workspace.undo_redo(true, cx);
            assert!(doc(workspace).info.annotations.is_empty());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn placement_tools_cancel_preview_and_commit_one_named_step(cx: &mut TestAppContext) {
    use pdfcraft_engine::StampKind;

    let original = blank();
    let (workspace, _temp) = fixture(cx, &original);
    let handle = cx.windows()[0];
    cx.update_window(handle, |_, window, cx| {
        open_panel(Panel::Comments, window, cx)
    })
    .unwrap();
    for (command, mode, subtype) in [
        ("draw-oval", CommentTool::Oval, "Circle"),
        ("draw-arrow", CommentTool::Arrow, "Line"),
        ("draw-ink", CommentTool::Ink, "Ink"),
        ("add-text-box", CommentTool::TextBox, "FreeText"),
        (
            "stamp-approved",
            CommentTool::Stamp(StampKind::Approved),
            "Stamp",
        ),
        ("stamp-draft", CommentTool::Stamp(StampKind::Draft), "Stamp"),
        (
            "stamp-confidential",
            CommentTool::Stamp(StampKind::Confidential),
            "Stamp",
        ),
    ] {
        let choose = |cx: &mut TestAppContext| match mode {
            CommentTool::TextBox => cx
                .update_window(handle, |_, window, cx| window.click(command, cx))
                .unwrap(),
            CommentTool::Stamp(_) => choose_comment_menu(cx, "stamp-tool", command),
            _ => choose_comment_menu(cx, "comment-shapes", command),
        };
        choose(cx);
        let (start, end) = cx
            .update_window(handle, |_, window, cx| {
                assert_tool(
                    workspace.read(cx),
                    Tool::Comment(mode),
                    CursorStyle::Crosshair,
                    false,
                );
                window.render_frame(cx);
                let start = window.find(PAGE).bounds().origin + point(px(49.), px(65.));
                let end = start + point(px(91.), px(42.));
                pointer(window, cx, start, "down");
                pointer(window, cx, end, "move");
                window.render_frame(cx);
                if mode == CommentTool::Ink {
                    assert!(window.try_find("pdf-ink-preview").is_some());
                }
                assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
                escape(window, cx);
                pointer(window, cx, end, "up");
                window.render_frame(cx);
                assert!(window.try_find("pdf-ink-preview").is_none());
                assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
                assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
                (start, end)
            })
            .unwrap();
        choose(cx);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            if matches!(mode, CommentTool::Stamp(_)) {
                window.click_at(PAGE, point(px(49.), px(65.)), cx);
            } else {
                window.drag(start, end, cx);
            }
            assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
            window.render_frame(cx);
            if mode == CommentTool::TextBox {
                assert!(workspace.read(cx).comments.composer_focused(window, cx));
                assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
                escape(window, cx);
                assert!(!workspace.read(cx).comments.composer_focused(window, cx));
                assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
            }
        })
        .unwrap();
        if mode == CommentTool::TextBox {
            choose(cx);
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.drag(start, end, cx);
                window.render_frame(cx);
                window.input("This quote needs a source.", cx);
                window.click("comment-post", cx);
            })
            .unwrap();
        }
        cx.update_window(handle, |_, _, cx| {
            let document = doc(workspace.read(cx));
            assert_eq!(document.undo_depth(), 1);
            assert!(document.undo_label().is_some());
            assert_eq!(document.info.annotations[0].subtype, subtype);
            let saved = workspace.read(cx).session.save_bytes(document.id).unwrap();
            assert!(saved.starts_with(&original));
            workspace.update(cx, |workspace, cx| {
                restore_bytes(workspace, &original, &saved, cx);
                workspace.undo_redo(false, cx);
            });
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn annotation_drag_scrolls_then_releases_outside_as_one_edit(cx: &mut TestAppContext) {
    let original = blank();
    let (workspace, _temp) = fixture(cx, &original);
    let handle = cx.windows()[0];
    let clock = cx.executor();
    cx.update_window(handle, |_, window, cx| {
        open_panel(Panel::Comments, window, cx)
    })
    .unwrap();
    choose_comment_menu(cx, "comment-shapes", "draw-rectangle");
    // The icons load before the clock is moved within an update.
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let origin = window.find(PAGE).bounds().origin;
        window.drag(
            origin + point(px(85.), px(140.)),
            origin + point(px(185.), px(210.)),
            cx,
        );
        window.render_frame(cx);
        let document = doc(workspace.read(cx));
        let before = document.info.annotations[0].rect;
        let page_before = window.find(PAGE).bounds();
        let view = window.find(("pdf-scroll", document.id.0)).bounds();
        let start = page_before.origin + point(px(135.), px(175.));
        let edge = point(start.x, view.bottom() - px(2.));
        let outside = point(start.x, view.bottom() + px(4.));
        for cancel in [true, false] {
            pointer(window, cx, start, "down");
            assert!(
                workspace
                    .read(cx)
                    .selected_comment(doc(workspace.read(cx)))
                    .is_some()
            );
            pointer(window, cx, edge, "move");
            pointer(window, cx, outside, "move");
            for _ in 0..4 {
                clock.advance_clock(std::time::Duration::from_millis(16));
                window.simulate_next_frame(cx);
                window.render_frame(cx);
            }
            assert!(window.find(PAGE).bounds().top() < page_before.top());
            assert_eq!(doc(workspace.read(cx)).undo_depth(), 1);
            assert_eq!(doc(workspace.read(cx)).info.annotations[0].rect, before);
            if cancel {
                escape(window, cx);
                pointer(window, cx, outside, "up");
                assert_eq!(doc(workspace.read(cx)).undo_depth(), 1);
                assert!(
                    workspace
                        .read(cx)
                        .selected_comment(doc(workspace.read(cx)))
                        .is_none()
                );
                window.press("home", cx);
                window.render_frame(cx);
            } else {
                pointer(window, cx, outside, "up");
            }
        }
        let document = doc(workspace.read(cx));
        assert_eq!(document.undo_depth(), 2);
        let after = document.info.annotations[0].rect;
        assert!(after[1] < before[1]);
        workspace.update(cx, |workspace, cx| {
            workspace.undo_redo(false, cx);
            assert_eq!(doc(workspace).info.annotations[0].rect, before);
            workspace.undo_redo(true, cx);
            assert_eq!(doc(workspace).info.annotations[0].rect, after);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn form_keyboard_steps_change_one_value_and_leave_the_reader_tool_alone(cx: &mut TestAppContext) {
    use pdfcraft_engine::{Edit, NewField};

    let mut source = Session::new();
    let id = source.open("Controls", None, blank(), None).unwrap();
    for (name, kind, bottom) in [
        ("Agree", NewField::CheckBox, 740.),
        (
            "Mode",
            NewField::Radio {
                group: Some("Mode".into()),
                export: "A".into(),
            },
            690.,
        ),
        (
            "Mode",
            NewField::Radio {
                group: Some("Mode".into()),
                export: "B".into(),
            },
            640.,
        ),
        (
            "Choice",
            NewField::Combo {
                options: vec!["One".into(), "Two".into()],
                editable: false,
            },
            590.,
        ),
    ] {
        source
            .apply(
                id,
                Edit::AddField {
                    page: 0,
                    rect: [36., bottom, 130., bottom + 20.],
                    kind,
                    name: Some(name.into()),
                },
            )
            .unwrap();
    }
    let original = source.save_bytes(id).unwrap();
    let (workspace, _temp) = fixture(cx, &original);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        window.render_frame(cx);
        open_panel(Panel::Forms, window, cx);
        window.render_frame(cx);
        window.click("choose-fill-form", cx);
        window.press("tab", cx);
        assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
        for (index, (key, field, expected)) in [
            ("space", "Agree", "Yes"),
            ("tab", "", ""),
            ("space", "Mode", "A"),
            ("right", "Mode", "B"),
            ("tab", "", ""),
            ("down", "Choice", "One"),
            ("down", "Choice", "Two"),
        ]
        .into_iter()
        .enumerate()
        {
            window.press(key, cx);
            assert_tool(
                workspace.read(cx),
                Tool::FillForm,
                CursorStyle::PointingHand,
                false,
            );
            let document = doc(workspace.read(cx));
            let depth = [1, 1, 2, 3, 3, 4, 5][index];
            assert_eq!(document.undo_depth(), depth);
            if !field.is_empty() {
                assert_eq!(
                    document
                        .form
                        .iter()
                        .find(|f| f.name == field)
                        .unwrap()
                        .value,
                    [expected]
                );
            }
        }
        escape(window, cx);
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
        workspace.update(cx, |workspace, cx| {
            let id = doc(workspace).id;
            let saved = workspace.session.save_bytes(id).unwrap();
            for _ in 0..5 {
                workspace.undo_redo(false, cx);
            }
            assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
            for _ in 0..5 {
                workspace.undo_redo(true, cx);
            }
            assert_eq!(workspace.session.save_bytes(id).unwrap(), saved);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn selection_toolbar_clears_the_previous_line_and_flips_at_the_reader_edge(
    cx: &mut TestAppContext,
) {
    let original = Session::new()
        .create_from_text("Draft", "A first line of text\nA second line of text")
        .unwrap();
    let (workspace, _temp) = fixture(cx, &original);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        window.render_frame(cx);
        let text = load_text(&workspace, cx);
        window.render_frame(cx);
        let current = workspace.read(cx);
        let first = text.find("first").remove(0).start;
        let second = text.find("second").remove(0);
        let previous_line = center(window, current, &text, first);
        let start = center(window, current, &text, second.start);
        let end = center(window, current, &text, second.end - 1);
        window.drag(start, end, cx);
        window.render_frame(cx);
        let toolbar = window.find("selection-toolbar");
        assert_eq!(toolbar.role(), Some(gpui_kit::Role::Toolbar));
        assert_eq!(toolbar.label(), Some("Selection actions"));
        let above = toolbar.bounds();
        assert!(above.bottom() < previous_line.y);
        let view = window
            .find(("pdf-scroll", doc(workspace.read(cx)).id.0))
            .bounds();
        let shift = start.y - view.top() - px(16.);
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: start,
                delta: ScrollDelta::Pixels(point(px(0.), -shift)),
                ..ScrollEvent::default()
            }),
            cx,
        );
        window.render_frame(cx);
        window.render_frame(cx);
        let below = window.find("selection-toolbar").bounds();
        assert!(below.top() > start.y - shift);
        assert!(view.contains(&below.origin) && view.contains(&below.bottom_right()));
        assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
        assert!(workspace.read(cx).active_text_selection().is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn keyboard_scroll_and_zoom_follow_the_reader_focus(cx: &mut TestAppContext) {
    let bytes = Session::new().create_blank(1500., 1200., 3).unwrap();
    let (workspace, _temp) = fixture(cx, &bytes);
    cx.update(crate::bind_zoom_keys);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        workspace.update(cx, |workspace, cx| workspace.focus_reader(window, cx));
        window.render_frame(cx);
        window.render_frame(cx);
        let current = workspace.read(cx);
        let surface = ("pdf-scroll", doc(current).id.0);
        let first = window.find(PAGE).bounds();
        window.press("down", cx);
        let moved = window.find(PAGE).bounds();
        assert!(moved.top() < first.top());
        window.press("right", cx);
        assert!(window.find(PAGE).bounds().left() < moved.left());
        window.press("up", cx);
        window.press("left", cx);
        assert_eq!(window.find(PAGE).bounds(), first);
        window.press("pagedown", cx);
        let scrolled = window.find(PAGE).bounds();
        assert!(scrolled.top() < first.top());
        window.press("pageup", cx);
        assert_eq!(window.find(PAGE).bounds(), first);
        window.press("space", cx);
        assert_eq!(window.find(PAGE).bounds(), scrolled);
        window.press("shift-space", cx);
        assert_eq!(window.find(PAGE).bounds(), first);
        window.press("end", cx);
        assert_eq!(workspace.read(cx).current_page(), Some(2));
        window.press("home", cx);
        assert_eq!(workspace.read(cx).current_page(), Some(0));
        window.press("down", cx);
        window.press("right", cx);
        let center = window.find(surface).bounds().center();
        let fraction = |window: &mut Window| {
            let page = window.find(PAGE).bounds();
            [
                (center.x - page.left()) / page.size.width,
                (center.y - page.top()) / page.size.height,
            ]
        };
        let original = fraction(window);
        window.simulate_mouse_move(center - point(px(150.), px(180.)), cx);
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        for key in ["=", "-", "=", "0"] {
            window.press(&format!("{modifier}-{key}"), cx);
            let actual = fraction(window);
            for (expected, actual) in original.into_iter().zip(actual) {
                assert!((expected - actual).abs() < 0.002, "zoom anchor after {key}");
            }
        }
        workspace.update(cx, |workspace, cx| {
            let id = workspace.active.unwrap();
            let reader = &mut workspace
                .documents
                .iter_mut()
                .find(|tab| tab.id == id)
                .unwrap()
                .reader;
            reader.set_mode(crate::reader::PageMode::Single);
            reader.go_to(0);
            cx.notify();
        });
        window.render_frame(cx);
        window.press("pagedown", cx);
        assert_eq!(workspace.read(cx).current_page(), Some(0));
        assert!(window.find(PAGE).bounds().top() < first.top());
        assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn find_marks_each_hit_and_escape_restores_reader_focus(cx: &mut TestAppContext) {
    let bytes = Session::new()
        .create_from_text("Search", "Clause A\nClause B\nClause C")
        .unwrap();
    let (workspace, _temp) = fixture(cx, &bytes);
    let handle = cx.windows()[0];
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_search(Some(Scope::Here), window, cx)
        });
        window.render_frame(cx);
        window.input("Clause", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    let selected = |cx: &mut App| {
        let current = workspace.read(cx);
        let document = doc(current);
        let marks: Vec<_> = current
            .find
            .as_ref()
            .unwrap()
            .marks((document.id, document.edit_generation()), 0)
            .map(|(_, active)| active)
            .collect();
        assert_eq!(marks.len(), 3);
        marks.iter().position(|&active| active).unwrap()
    };
    assert_eq!(cx.update(selected), 0);
    for (key, hit) in [("enter", 1), ("shift-enter", 0)] {
        cx.update_window(handle, |_, window, cx| {
            assert!(
                workspace
                    .read(cx)
                    .find
                    .as_ref()
                    .unwrap()
                    .focused(window, cx)
            );
            window.press(key, cx);
        })
        .unwrap();
        assert_eq!(cx.update(selected), hit);
    }
    cx.update_window(handle, |_, window, cx| {
        escape(window, cx);
        assert!(!workspace.read(cx).panel_visible(Panel::Search, cx));
        assert!(workspace.read(cx).focus.is_focused(window));
        assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_search_of_all_files_reads_the_folder_and_leads_to_each_place(cx: &mut TestAppContext) {
    let pdf = |text| Session::new().create_from_text("Search", text).unwrap();
    let (workspace, folder) = fixture(cx, &pdf("Rent is due.\nThe rent is late."));
    let other = folder.path().join("Lease.pdf");
    std::fs::write(&other, &*pdf("Parties\nThe rent.\nNo rent, no lease.")).unwrap();
    std::fs::write(folder.path().join("Damaged.pdf"), "%PDF-1.7\n").unwrap();
    let handle = cx.windows()[0];
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_folder(folder.path().to_owned(), cx);
        });
        open_panel(Panel::Bookmarks, window, cx);
        workspace.update(cx, |workspace, cx| {
            workspace.open_search(Some(Scope::Files), window, cx);
        });
        window.render_frame(cx);
        window.input("rent", cx);
    })
    .unwrap();
    let settle = |cx: &mut TestAppContext| {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(250));
        }
        cx.run_until_parked();
    };
    settle(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // The open PDF comes first, and the one that cannot be read is told.
        assert!(window.try_find("search-hit-0-1").is_some());
        assert!(window.try_find("search-hit-1-1").is_some());
        assert!(window.try_find("search-file-2").is_none());
        window.click("search-hit-1-1", cx);
    })
    .unwrap();
    settle(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let current = workspace.read(cx);
        let document = doc(current);
        assert_eq!(document.name, "Lease.pdf");
        let find = current.find.as_ref().unwrap();
        let marks = find.marks((document.id, document.edit_generation()), 0);
        assert_eq!(marks.map(|(_, on)| on).collect::<Vec<_>>(), [false, true]);
        // Escape goes back to the page and the panel that was there.
        workspace.update(cx, |workspace, cx| {
            workspace.open_search(None, window, cx);
        });
        window.render_frame(cx);
        escape(window, cx);
        assert!(workspace.read(cx).panel_visible(Panel::Bookmarks, cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn organize_keyboard_delete_and_rotation_each_undo_the_selected_pages(cx: &mut TestAppContext) {
    let bytes = Session::new().create_blank(612., 792., 3).unwrap();
    let (workspace, _temp) = fixture(cx, &bytes);
    let handle = cx.windows()[0];
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("pdf::OrganizeRibbon", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        window.click(("organize-page", 0_usize), cx);
        window.click_with_options(
            ("organize-page", 1_usize),
            ClickOptions::new().with_modifiers(Modifiers {
                shift: true,
                ..Modifiers::none()
            }),
            cx,
        );
        window.render_frame(cx);
        window.click("pdf::RotateClockwise", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        let current = workspace.read(cx);
        let document = doc(current);
        assert_eq!(document.undo_depth(), 1);
        assert_eq!(
            document
                .info
                .pages
                .iter()
                .map(|page| page.rotation)
                .collect::<Vec<_>>(),
            [90, 90, 0]
        );
        assert_eq!(current.organizer.pages(document).unwrap().len(), 2);
        window.render_frame(cx);
        window.click(("organize-page", 0_usize), cx);
        window.click_with_options(
            ("organize-page", 1_usize),
            ClickOptions::new().with_modifiers(Modifiers {
                shift: true,
                ..Modifiers::none()
            }),
            cx,
        );
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.press("backspace", cx);
        let document = doc(workspace.read(cx));
        assert_eq!(document.info.pages.len(), 1);
        assert_eq!(document.undo_depth(), 2);
        workspace.update(cx, |workspace, cx| {
            let id = doc(workspace).id;
            let after = workspace.session.save_bytes(id).unwrap();
            workspace.undo_redo(false, cx);
            assert_eq!(doc(workspace).info.pages.len(), 3);
            workspace.undo_redo(false, cx);
            assert_eq!(workspace.session.save_bytes(id).unwrap(), bytes);
            workspace.undo_redo(true, cx);
            workspace.undo_redo(true, cx);
            assert_eq!(workspace.session.save_bytes(id).unwrap(), after);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn arrow_endpoints_move_independently_and_undo_cleanly(cx: &mut TestAppContext) {
    let (workspace, _temp) = fixture(cx, &blank());
    let handle = cx.windows()[0];
    cx.update_window(handle, |_, window, cx| {
        open_panel(Panel::Comments, window, cx)
    })
    .unwrap();
    choose_comment_menu(cx, "comment-shapes", "draw-arrow");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let origin = window.find(PAGE).bounds().origin;
        window.drag(
            origin + point(px(65.), px(75.)),
            origin + point(px(165.), px(115.)),
            cx,
        );
        window.render_frame(cx);
        window.click_at(PAGE, point(px(115.), px(95.)), cx);
        window.render_frame(cx);
        let id = doc(workspace.read(cx)).id;
        let before = workspace.read(cx).session.save_bytes(id).unwrap();
        let endpoints = doc(workspace.read(cx)).info.annotations[0].points.clone();
        let handle = window
            .find(("pdf-comment-handle", 1_usize))
            .bounds()
            .center();
        window.drag(handle, handle + point(px(25.), px(10.)), cx);
        let changed = &doc(workspace.read(cx)).info.annotations[0].points;
        assert_eq!(changed[0], endpoints[0]);
        assert_ne!(changed[1], endpoints[1]);
        assert_eq!(doc(workspace.read(cx)).undo_depth(), 2);
        let after = workspace.read(cx).session.save_bytes(id).unwrap();
        workspace.update(cx, |workspace, cx| {
            restore_bytes(workspace, &before, &after, cx)
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn redaction_rectangle_escapes_then_marks_one_region(cx: &mut TestAppContext) {
    let original = blank();
    let (workspace, _temp) = fixture(cx, &original);
    cx.update_window(cx.windows()[0], |_, window, cx| {
        window.render_frame(cx);
        open_panel(Panel::Edit, window, cx);
        window.render_frame(cx);
        window.click("pdf-mark-redaction", cx);
        assert_tool(
            workspace.read(cx),
            Tool::Redact,
            CursorStyle::Crosshair,
            false,
        );
        window.render_frame(cx);
        let start = window.find(PAGE).bounds().origin + point(px(70.), px(65.));
        let end = start + point(px(100.), px(32.));
        pointer(window, cx, start, "down");
        pointer(window, cx, end, "move");
        window.render_frame(cx);
        escape(window, cx);
        pointer(window, cx, end, "up");
        assert_eq!(doc(workspace.read(cx)).undo_depth(), 0);
        window.render_frame(cx);
        window.click("pdf-mark-redaction", cx);
        window.render_frame(cx);
        window.drag(start, end, cx);
        assert_tool(workspace.read(cx), Tool::Select, CursorStyle::Arrow, false);
        let document = doc(workspace.read(cx));
        assert_eq!(document.undo_depth(), 1);
        assert_eq!(document.redaction_marks(), 1);
        let saved = workspace.read(cx).session.save_bytes(document.id).unwrap();
        workspace.update(cx, |workspace, cx| {
            restore_bytes(workspace, &original, &saved, cx)
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_command_and_a_file_are_counted_without_their_names(cx: &mut TestAppContext) {
    let (_, dir) = fixture(cx, &blank());
    let release = shell::updates::Release {
        name: "SynckHub PDF",
        app: "pdf",
        version: "1.0.0",
        key: Some("one"),
        feed: "",
    };
    cx.update(|cx| {
        shell::statistics::start("pdf", &release, dir.path(), None, |_| Vec::new(), cx);
    });
    let window = cx.windows()[0];
    cx.dispatch_action(window, super::super::ZoomIn);
    cx.dispatch_action(window, super::super::ZoomIn);
    let (_, next) = cx.read(shell::statistics::reports).unwrap();
    assert!(next.contains("\"command.zoom-in\": 2"), "{next}");
    assert!(!next.to_lowercase().contains("interaction"), "{next}");
}
