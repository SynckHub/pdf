use gpui_kit::*;
use pdfcraft_engine::{DocId, Edit, Markup, NewAnnotation, Shape, Style, links::document_url};
use pdfcraft_render::{DestView, LinkTarget, PageRenderer};
use shell::settings::Interface;

use super::{Panel, Workspace};
use crate::{
    l10n::tr,
    reader::{TextSelection, Zoom, text_request},
};

impl Workspace {
    pub(super) fn select_all_text(&self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) {
            tab.reader.select_all_text();
            cx.notify();
        }
    }

    pub(crate) fn copy_text(&self, cx: &mut Context<Self>) {
        let Some((id, selection)) = self.active_text_selection() else {
            return;
        };
        let Some(doc) = self.session.get(id).filter(|doc| doc.allows_copying()) else {
            return;
        };
        let generation = doc.edit_generation();
        let config = self.session.render_config(id).expect("open document");
        let bytes = doc.display.clone();
        let task = cx
            .background_executor()
            .spawn(async move { selection.copy(&mut PageRenderer::new(bytes, config)) });
        cx.spawn(async move |entity, cx| {
            let text = task.await;
            let _ = entity.update(cx, |workspace, cx| {
                if workspace.active_text_selection() == Some((id, selection))
                    && workspace
                        .session
                        .get(id)
                        .is_some_and(|doc| doc.edit_generation() == generation)
                {
                    if let Some(text) = text {
                        if !text.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                    } else {
                        workspace.status = Some(tr("copy-text-failed"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn active_text_selection(&self) -> Option<(DocId, TextSelection)> {
        let id = self.active?;
        Some((id, self.documents.get_id(id)?.reader.text_selection()?))
    }

    pub(crate) fn highlight_text(&mut self, cx: &mut Context<Self>) {
        self.mark_text(Markup::Highlight, cx);
    }

    pub(crate) fn mark_text(&mut self, kind: Markup, cx: &mut Context<Self>) {
        self.mark_selected_text(Some(kind), cx);
    }

    pub(super) fn redact_selected_text(&mut self, cx: &mut Context<Self>) {
        self.mark_selected_text(None, cx);
    }

    fn mark_selected_text(&mut self, kind: Option<Markup>, cx: &mut Context<Self>) {
        let Some((id, selection)) = self.active_text_selection() else {
            return;
        };
        let Some(doc) = self.session.get(id).filter(|doc| doc.allows_annotation()) else {
            return;
        };
        let generation = doc.edit_generation();
        let config = self.session.render_config(id).expect("open document");
        let bytes = doc.display.clone();
        let pages = doc.info.pages.clone();
        let author = cx.global::<Interface>().comment_author();
        let cached: Option<Vec<_>> = selection
            .pages()
            .map(|page| self.page_cache.current_text(doc, page))
            .collect();
        if let Some(text) = cached {
            let edits = selection
                .pages()
                .zip(text)
                .filter_map(|(page, text)| {
                    selection_edit(selection, page, &text, &pages[page], kind, &author)
                })
                .collect();
            self.apply_text_marks(id, kind, edits, cx);
            return;
        }
        let task = cx.background_executor().spawn(async move {
            let mut renderer = PageRenderer::new(bytes, config);
            let mut edits = Vec::new();
            for page in selection.pages() {
                let text = renderer.render(text_request(page)).text?;
                if let Some(edit) =
                    selection_edit(selection, page, &text, &pages[page], kind, &author)
                {
                    edits.push(edit);
                }
            }
            Some(edits)
        });
        cx.spawn(async move |entity, cx| {
            let edits = task.await;
            let _ = entity.update(cx, |workspace, cx| {
                if workspace.active_text_selection() != Some((id, selection))
                    || workspace
                        .session
                        .get(id)
                        .is_none_or(|doc| doc.edit_generation() != generation)
                {
                    return;
                }
                if let Some(edits) = edits {
                    workspace.apply_text_marks(id, kind, edits, cx);
                } else {
                    workspace.status = Some(tr(if kind.is_none() {
                        shell::l10n::key("pdf-redact-text-failed")
                    } else {
                        shell::l10n::key("highlight-text-failed")
                    }));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_text_marks(
        &mut self,
        id: DocId,
        kind: Option<Markup>,
        mut edits: Vec<Edit>,
        cx: &mut Context<Self>,
    ) {
        let edit = match edits.len() {
            0 => return,
            1 => edits.pop().unwrap(),
            _ => Edit::Batch {
                label: tr(kind.map_or(
                    shell::l10n::key("pdf-mark-redaction"),
                    crate::tool::markup_label,
                ))
                .to_string(),
                edits,
            },
        };
        let page = self.current_page().unwrap_or(0);
        if self.apply_edit(id, edit, page, cx) {
            if kind.is_none() {
                self.status = None;
            } else if matches!(
                self.tool,
                crate::tool::Tool::Comment(crate::tool::CommentTool::Markup(_))
            ) {
                self.complete_tool(false, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn finish_markup(&mut self, kind: Markup, cx: &mut Context<Self>) {
        if self.active_text_selection().is_some() {
            self.mark_text(kind, cx);
        }
    }

    pub(crate) fn markup_without_text(&mut self, cx: &mut Context<Self>) {
        self.status = Some(tr(if self.can_make_searchable() {
            shell::l10n::key("pdf-markup-make-searchable")
        } else {
            shell::l10n::key("pdf-markup-no-text")
        }));
        cx.notify();
    }

    pub(crate) fn comment_on_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_panel(Panel::Comments, window, cx);
        self.start_note(window, cx);
    }

    pub(crate) fn is_link_at(&self, id: DocId, page: usize, at: [f32; 2]) -> bool {
        self.link_at(id, page, at)
            .is_some_and(|target| matches!(target, LinkTarget::Page(..) | LinkTarget::Uri(_)))
    }

    fn link_at(&self, id: DocId, page: usize, at: [f32; 2]) -> Option<&LinkTarget> {
        let doc = self.session.get(id)?;
        let info = doc.info.pages.get(page)?;
        let [x, y] = info.view_to_user(at[0], at[1]);
        doc.info
            .links
            .iter()
            .find(|link| link.page == page && link.contains(x, y))
            .map(|link| &link.target)
    }

    pub(crate) fn follow_link(
        &mut self,
        id: DocId,
        page: usize,
        at: [f32; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != Some(id) {
            return;
        }
        let Some(target) = self.link_at(id, page, at) else {
            return;
        };
        match target {
            LinkTarget::Page(page, view) => self.go_to_destination(id, *page, *view, window, cx),
            LinkTarget::Uri(uri) => {
                let Ok(url) = document_url(uri) else {
                    self.status = Some(tr("blocked-link"));
                    cx.notify();
                    return;
                };
                cx.open_url(&url);
            }
            _ => (),
        }
    }

    pub(super) fn go_to_destination(
        &mut self,
        id: DocId,
        page: usize,
        view: DestView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.session.get(id) else {
            return;
        };
        let Some(info) = doc.info.pages.get(page) else {
            return;
        };
        let before = self.active_visit();
        let Some(tab) = self.documents.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        let zoom = match view {
            DestView::Fit | DestView::FitR { .. } => Some(Zoom::FitPage),
            DestView::FitH { .. } => Some(Zoom::FitWidth),
            DestView::Xyz {
                zoom: Some(value), ..
            } => Some(Zoom::PdfScale(value)),
            _ => None,
        };
        if let Some(zoom) = zoom {
            tab.reader.zoom(zoom, &doc.info.pages);
        }
        let [left, top] = match view {
            DestView::Xyz { left, top, .. } => [left, top],
            DestView::FitV { left } => [left, None],
            DestView::FitH { top } => [None, top],
            DestView::FitR { rect } => [Some(rect[0]), Some(rect[3])],
            _ => [None, None],
        };
        tab.reader
            .go_to_fraction(page, info.dest_fraction(left, top, 0));
        window.focus(&self.focus, cx);
        if let Some(after) = self.active_visit() {
            self.window_state.history.record(before, after);
        }
        cx.notify();
    }
}

fn selection_edit(
    selection: TextSelection,
    page: usize,
    text: &pdfcraft_render::PageText,
    info: &pdfcraft_render::PageInfo,
    kind: Option<Markup>,
    author: &str,
) -> Option<Edit> {
    let quads: Vec<_> = text
        .line_rects(selection.glyphs(page, text))
        .into_iter()
        .map(|rect| info.view_rect_to_quad(rect))
        .collect();
    if quads.is_empty() {
        return None;
    }
    let shape = match kind {
        Some(kind) => Shape::TextMarkup { kind, quads },
        None => Shape::Redact {
            quads,
            overlay: String::new(),
            look: Default::default(),
        },
    };
    Some(Edit::AddAnnotation(NewAnnotation {
        page,
        style: Style::default_for(&shape),
        shape,
        contents: String::new(),
        author: author.to_owned(),
    }))
}
