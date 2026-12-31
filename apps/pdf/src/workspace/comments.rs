use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use fluent_bundle::FluentArgs;
use gpui_kit::{
    component::{Selectable as _, input::TextareaState},
    prelude::*,
    *,
};
use pdfcraft_engine::{DocId, Document, Edit, NewAnnotation, NoteIcon, ReviewState, Shape, Style};
use pdfcraft_render::{Annotation, thread_tops};
use shell::{
    comments::{
        self, Comment, CommentsPanel, Compose, Composer, Filter, Group, Kind, Target, Thread,
        ThreadAction,
    },
    l10n::key,
    metrics,
    palette::Palette,
    panels::tools,
    settings::Interface,
    widgets::{ButtonLabel as _, button},
};

use super::{Panel, Workspace};

mod interaction;
mod quotes;
use crate::{
    l10n::{tr, tr_args},
    reader::NoteEditor,
};
pub(crate) use interaction::{AnnotationHit, AnnotationOutline};

#[derive(Default)]
pub(super) struct PdfComments {
    scroll: ScrollHandle,
    selected: Option<(DocId, u64, String)>,
    draft: Option<Draft>,
    filter: Filter,
    expanded: bool,
    reveal: Cell<bool>,
    quotes: quotes::Quotes,
}

struct Draft {
    doc: DocId,
    generation: u64,
    page: usize,
    action: DraftAction,
    input: Entity<TextareaState>,
    thread: Option<String>,
}

#[derive(Clone)]
pub(super) enum DraftAction {
    New(Shape),
    Reply(usize),
    Change(usize),
    ChangeNote(usize),
}

impl DraftAction {
    fn is_note(&self) -> bool {
        matches!(self, Self::New(Shape::Note { .. }) | Self::ChangeNote(_))
    }
}

const PENDING_NOTE: &str = "pending-note";

impl PdfComments {
    pub(super) fn is_writing_in(&self, id: DocId, cx: &App) -> bool {
        let draft = self.draft.as_ref().filter(|draft| draft.doc == id);
        draft.is_some_and(|draft| !draft.input.read(cx).value().trim().is_empty())
    }

    pub(super) fn composer_focused(&self, window: &Window, cx: &App) -> bool {
        self.draft.as_ref().is_some_and(|draft| {
            draft
                .input
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
        })
    }

    pub(super) fn close_document(&mut self, id: DocId) {
        if self.draft.as_ref().is_some_and(|draft| draft.doc == id) {
            self.draft = None;
        }
        self.quotes.close(id);
        if self.selected.as_ref().is_some_and(|(doc, _, _)| *doc == id) {
            self.selected = None;
        }
    }
}

impl Workspace {
    pub(super) fn refresh_comment_quotes(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active
            && let Some(doc) = self.session.get(id)
            && let Some(config) = self.session.render_config(id)
        {
            self.comments.quotes.refresh(doc, config, cx);
        }
    }

    pub(super) fn comment_filter(&self, p: Palette, cx: &Context<Self>) -> AnyElement {
        comments::filter_button(self.comments.filter, p, cx, {
            let workspace = cx.weak_entity();
            move |filter, cx| {
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.comments.filter = filter;
                    cx.notify();
                });
            }
        })
        .into_any_element()
    }

    pub(super) fn comments_panel(
        &self,
        doc: &Document,
        width: f32,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(Pixels::ZERO)
            .when_some(
                self.selected_comment(doc).filter(|comment| {
                    doc.allows_annotation() && !comment.locked && self.pending_note(doc).is_none()
                }),
                |body, selected| {
                    body.child(
                        div()
                            .flex_shrink_0()
                            .px(metrics::PANEL_PAD)
                            .pt(metrics::S8)
                            .pb(metrics::S4)
                            .child(self.comment_style(doc, selected, p, cx)),
                    )
                },
            )
            .child(self.thread_list(doc, width, p, cx));
        body.into_any_element()
    }

    pub(super) fn add_rectangle(&mut self, cx: &mut Context<Self>) {
        let Some((id, page, rect)) = self
            .documents
            .iter()
            .find(|doc| Some(doc.id) == self.active)
            .and_then(|tab| {
                let selection = tab.reader.selection()?;
                let page = self.session.get(tab.id)?.info.pages.get(selection.page)?;
                let rect = selection.rect(page);
                (rect[0] < rect[2] && rect[1] < rect[3]).then(|| {
                    (
                        tab.id,
                        selection.page,
                        page.view_rect_to_user(rect).map(f64::from),
                    )
                })
            })
        else {
            self.status = Some(tr("rectangle-select-region"));
            cx.notify();
            return;
        };
        self.annotate(id, page, Shape::Rectangle { rect }, String::new(), cx);
    }

    pub(super) fn start_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, selection)) = self.active_text_selection() else {
            return;
        };
        let Some(doc) = self.session.get(id) else {
            return;
        };
        let Some((page, text)) = selection.pages().find_map(|page| {
            self.page_cache
                .current_text(doc, page)
                .map(|text| (page, text))
        }) else {
            return;
        };
        let Some(glyph) = text.glyphs.get(selection.glyphs(page, &text).start) else {
            return;
        };
        let at = doc.info.pages[page]
            .view_to_user_f64(f64::from(glyph.rect[0]), f64::from(glyph.rect[1]));
        self.begin_comment_draft(
            id,
            page,
            DraftAction::New(Shape::Note {
                at,
                icon: NoteIcon::Note,
            }),
            "",
            window,
            cx,
        );
    }

    pub(super) fn begin_comment_draft(
        &mut self,
        id: DocId,
        page: usize,
        action: DraftAction,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc) = self.session.get(id).filter(|doc| doc.allows_annotation()) else {
            return false;
        };
        if let Some(draft) = self
            .comments
            .draft
            .as_ref()
            .filter(|draft| draft.doc == id && draft.generation == doc.edit_generation())
        {
            draft.input.read(cx).focus_handle(cx).focus(window, cx);
            return false;
        }
        let generation = doc.edit_generation();
        let (mode, thread) = match action {
            DraftAction::New(_) => (Compose::New, None),
            DraftAction::Reply(index) => (Compose::Reply, Some(format!("{page}:{index}"))),
            DraftAction::Change(index) | DraftAction::ChangeNote(index) => {
                (Compose::Edit, Some(format!("{page}:{index}")))
            }
        };
        let input = comments::composer(mode, window, cx);
        input.update(cx, |input, cx| input.set_value(initial, window, cx));
        input.read(cx).focus_handle(cx).focus(window, cx);
        if action.is_note() {
            self.show_panel(Panel::Comments, window, cx);
        }
        self.comments.draft = Some(Draft {
            doc: id,
            generation,
            page,
            action,
            input,
            thread,
        });
        self.comments.reveal.set(true);
        cx.notify();
        true
    }

    pub(super) fn escape_comment_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.comments.composer_focused(window, cx) {
            return false;
        }
        if !self.finish_note(window, cx) {
            self.comments.draft = None;
        }
        true
    }

    pub(super) fn finish_note(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(draft) = self
            .comments
            .draft
            .as_ref()
            .filter(|draft| Some(draft.doc) == self.active && draft.action.is_note())
        else {
            return false;
        };
        let text = draft.input.read(cx).value();
        if text.trim().is_empty() {
            self.comments.draft = None;
            cx.notify();
        } else {
            self.post_comment(&text, window, cx);
        }
        true
    }

    fn post_comment(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.comments.draft.as_ref() else {
            return;
        };
        if text.trim().is_empty() || self.active != Some(draft.doc) {
            return;
        }
        let Some(doc) = self.session.get(draft.doc) else {
            return;
        };
        if doc.edit_generation() != draft.generation {
            self.status = Some(tr("note-target-changed"));
            cx.notify();
            return;
        }
        let (id, page) = (draft.doc, draft.page);
        let draft_action = draft.action.clone();
        let applied = match &draft_action {
            DraftAction::New(shape) => self.annotate(id, page, shape.clone(), text.to_owned(), cx),
            DraftAction::Reply(index) => {
                let index = *index;
                let edit = Edit::ReplyToAnnotation {
                    page,
                    index,
                    text: text.to_owned(),
                    author: cx.global::<Interface>().comment_author(),
                };
                self.edit_selected_comment(id, page, index, edit, cx)
            }
            DraftAction::Change(index) | DraftAction::ChangeNote(index) => {
                let index = *index;
                if self
                    .selected_comment(doc)
                    .and_then(|note| note.contents.as_deref())
                    == Some(text)
                {
                    self.comments.draft = None;
                    window.focus(&self.focus, cx);
                    cx.notify();
                    return;
                }
                let edit = Edit::SetAnnotationContents {
                    page,
                    index,
                    text: text.to_owned(),
                };
                self.edit_selected_comment(id, page, index, edit, cx)
            }
        };
        if applied {
            if matches!(draft_action, DraftAction::New(Shape::Note { .. }))
                && let Some(doc) = self.session.get(id)
                && let Some(note) = doc
                    .info
                    .annotations
                    .iter()
                    .rev()
                    .find(|a| a.page == page && a.subtype == "Text")
            {
                self.set_comment_selection(id, doc.edit_generation(), page, note.index);
                if self.comments.filter == Filter::Resolved {
                    self.comments.filter = Filter::All;
                }
            }
            self.comments.draft = None;
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn annotate(
        &mut self,
        id: DocId,
        page: usize,
        shape: Shape,
        contents: String,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_edit(
            id,
            Edit::AddAnnotation(NewAnnotation {
                page,
                style: Style::default_for(&shape),
                shape,
                contents,
                author: cx.global::<Interface>().comment_author(),
            }),
            page,
            cx,
        )
    }

    fn thread_list(
        &self,
        doc: &Document,
        width: f32,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = doc.id;
        let generation = doc.edit_generation();
        let grouped = comment_groups(&doc.info.annotations);
        let unknown = tr("comment-unknown-author");
        let author = cx.global::<Interface>().comment_author();
        let mut pages = BTreeMap::new();
        for (root, replies) in grouped {
            let group = pages.entry(root.page).or_insert_with(|| {
                let mut args = FluentArgs::new();
                args.set("page", root.page + 1);
                Group {
                    id: root.page.into(),
                    label: tr_args("page-number", &args),
                    threads: Vec::new(),
                }
            });
            let kind = annotation_kind(root);
            let resolved = resolved(&replies);
            let mut actions = Vec::new();
            if doc.allows_annotation() {
                if !resolved {
                    actions.push(ThreadAction::Reply);
                    if !root.locked {
                        actions.push(ThreadAction::Edit);
                    }
                }
                actions.push(ThreadAction::Resolve);
                if doc.annotation_deletable(root.page, root.index) {
                    actions.push(ThreadAction::Delete);
                }
            }
            group.threads.push(Thread {
                id: format!("{}:{}", root.page, root.index),
                kind,
                root: comment(root, &unknown),
                created: annotation_time(doc, root),
                replies: replies
                    .into_iter()
                    .filter(|reply| reply.index != root.index || reply.page != root.page)
                    .filter(|reply| reply.state.is_none())
                    .map(|reply| comment(reply, &unknown))
                    .collect(),
                quote: self
                    .comments
                    .quotes
                    .get(id, generation, root.page, root.index),
                attached: true,
                resolved,
                shared: None,
                share_label: None,
                actions,
            });
        }
        let draft = self.comment_draft(doc);
        let composer = draft
            .filter(|draft| !draft.action.is_note())
            .map(|draft| self.draft_composer(draft, cx));
        let pending = self.pending_note(doc);
        let pending_label = tr("comment-write");
        if let Some(draft) = pending {
            let group = pages.entry(draft.page).or_insert_with(|| {
                let mut args = FluentArgs::new();
                args.set("page", draft.page + 1);
                Group {
                    id: draft.page.into(),
                    label: tr_args("page-number", &args),
                    threads: Vec::new(),
                }
            });
            group.threads.push(Thread {
                id: PENDING_NOTE.to_owned(),
                kind: Kind::Note,
                root: Comment {
                    author: &author,
                    text: &pending_label,
                },
                created: comments::CommentTime::Date(chrono::Utc::now()),
                replies: Vec::new(),
                quote: None,
                attached: true,
                resolved: false,
                shared: None,
                share_label: None,
                actions: Vec::new(),
            });
        }
        let active = if pending.is_some() {
            Some(PENDING_NOTE)
        } else {
            self.comments
                .selected
                .as_ref()
                .filter(|(doc, version, _)| *doc == id && *version == generation)
                .map(|(_, _, key)| key.as_str())
        };
        let workspace = cx.weak_entity();
        CommentsPanel {
            width,
            groups: pages.into_values().collect(),
            active,
            expanded: active.filter(|_| self.comments.expanded),
            composer,
            on_page_editor: draft.filter(|draft| draft.action.is_note()).and(active),
            scroll: &self.comments.scroll,
            reveal_active: self.comments.reveal.take(),
            filter: self.comments.filter,
            author: &author,
            on_select: {
                let workspace = workspace.clone();
                Rc::new(move |key, _, window, cx| {
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.select_comment(id, generation, key, window, cx);
                    });
                })
            },
            on_change: Rc::new(move |key, action, window, cx| {
                let _ = workspace.update(cx, |workspace, cx| match action {
                    ThreadAction::Reply | ThreadAction::Edit => {
                        if workspace.select_comment(id, generation, key, window, cx) {
                            workspace.start_thread_draft(action == ThreadAction::Edit, window, cx);
                        }
                    }
                    ThreadAction::Resolve | ThreadAction::Delete => {
                        workspace.change_comment(id, generation, key, action, cx);
                    }
                    ThreadAction::Share => {}
                });
            }),
        }
        .render(p, cx)
    }

    fn comment_draft(&self, doc: &Document) -> Option<&Draft> {
        self.comments
            .draft
            .as_ref()
            .filter(|draft| draft.doc == doc.id && draft.generation == doc.edit_generation())
    }

    fn pending_note(&self, doc: &Document) -> Option<&Draft> {
        self.comment_draft(doc)
            .filter(|draft| matches!(draft.action, DraftAction::New(Shape::Note { .. })))
    }

    fn draft_composer<'a>(&self, draft: &'a Draft, cx: &Context<Self>) -> Composer<'a> {
        let workspace = cx.weak_entity();
        Composer {
            target: match (&draft.action, draft.thread.as_deref()) {
                (DraftAction::Reply(_), Some(thread)) => Target::Reply(thread),
                (DraftAction::Change(_) | DraftAction::ChangeNote(_), Some(thread)) => {
                    Target::Edit(thread)
                }
                _ => {
                    let mut args = FluentArgs::new();
                    args.set("page", draft.page + 1);
                    Target::New(tr_args("comment-on-page", &args))
                }
            },
            input: draft.input.clone(),
            on_post: {
                let workspace = workspace.clone();
                Rc::new(move |text, window, cx| {
                    let _ = workspace
                        .update(cx, |workspace, cx| workspace.post_comment(text, window, cx));
                })
            },
            on_click_away: draft.action.is_note().then(|| {
                let workspace = workspace.clone();
                let input = draft.input.clone();
                Rc::new(move |window: &mut Window, cx: &mut App| {
                    let _ = workspace.update(cx, |workspace, cx| {
                        if workspace
                            .comments
                            .draft
                            .as_ref()
                            .is_some_and(|draft| draft.input == input)
                        {
                            workspace.finish_note(window, cx);
                        }
                    });
                }) as Rc<dyn Fn(&mut Window, &mut App)>
            }),
            on_cancel: Rc::new(move |window, cx| {
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.comments.draft = None;
                    window.focus(&workspace.focus, cx);
                    cx.notify();
                });
            }),
        }
    }

    pub(super) fn note_editor(
        &self,
        doc: &Document,
        p: Palette,
        cx: &Context<Self>,
    ) -> Option<NoteEditor> {
        let draft = self.comment_draft(doc)?;
        let page = doc.info.pages.get(draft.page)?;
        let (anchor, author, pending) = match &draft.action {
            DraftAction::New(Shape::Note { at: [x, y], .. }) => {
                let [x, y] = page.user_to_view(*x as f32, *y as f32);
                (
                    [x, y, x, y],
                    cx.global::<Interface>().comment_author().into(),
                    true,
                )
            }
            DraftAction::ChangeNote(index) => {
                let annotation = doc
                    .info
                    .annotations
                    .iter()
                    .find(|note| note.page == draft.page && note.index == *index)?;
                let outline = AnnotationOutline::of(doc, annotation)?;
                (
                    outline.view,
                    comment(annotation, &tr("comment-unknown-author"))
                        .author
                        .to_owned()
                        .into(),
                    false,
                )
            }
            _ => return None,
        };
        Some(NoteEditor {
            page: draft.page,
            anchor,
            pending,
            content: comments::note_editor(author, self.draft_composer(draft, cx), p, cx),
        })
    }

    fn select_comment(
        &mut self,
        id: DocId,
        generation: u64,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((page, index)) = self.comment_location(id, generation, key) else {
            return false;
        };
        let Some(root) = self.session.get(id).and_then(|doc| {
            doc.info
                .annotations
                .iter()
                .find(|a| a.page == page && a.index == index && a.is_comment())
        }) else {
            return false;
        };
        let same = self
            .comments
            .selected
            .as_ref()
            .is_some_and(|(doc, version, selected)| {
                *doc == id && *version == generation && selected == key
            });
        self.comments.expanded = !same || !self.comments.expanded;
        self.comments.selected = Some((id, generation, key.to_owned()));
        self.go_to_destination(
            id,
            page,
            pdfcraft_render::DestView::Xyz {
                left: None,
                top: Some(root.rect[3]),
                zoom: None,
            },
            window,
            cx,
        );
        cx.notify();
        true
    }

    fn comment_location(&self, id: DocId, generation: u64, key: &str) -> Option<(usize, usize)> {
        let doc = self.session.get(id)?;
        if self.active != Some(id) || doc.edit_generation() != generation {
            return None;
        }
        let (page, index) = key.split_once(':')?;
        Some((page.parse().ok()?, index.parse().ok()?))
    }

    pub(super) fn selected_comment<'a>(&self, doc: &'a Document) -> Option<&'a Annotation> {
        let (id, generation, key) = self.comments.selected.as_ref()?;
        if *id != doc.id {
            return None;
        }
        let (page, index) = self.comment_location(*id, *generation, key)?;
        doc.info
            .annotations
            .iter()
            .find(|annotation| annotation.page == page && annotation.index == index)
    }

    pub(super) fn edit_selected_comment(
        &mut self,
        id: DocId,
        page: usize,
        index: usize,
        edit: Edit,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.apply_edit(id, edit, page, cx) {
            return false;
        }
        let doc = self.session.get(id).expect("edited document");
        self.comments.selected = Some((id, doc.edit_generation(), format!("{page}:{index}")));
        true
    }

    fn start_thread_draft(&mut self, edit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return;
        };
        let Some(comment) = self.selected_comment(doc) else {
            return;
        };
        let action = if edit {
            DraftAction::Change(comment.index)
        } else {
            DraftAction::Reply(comment.index)
        };
        let initial = if edit {
            comment.contents.clone().unwrap_or_default()
        } else {
            String::new()
        };
        self.begin_comment_draft(doc.id, comment.page, action, &initial, window, cx);
    }

    fn comment_style(
        &self,
        doc: &Document,
        selected: &Annotation,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let opacity = doc
            .comment_props(selected.page, selected.index)
            .map(|props| props.opacity);
        let colours = [
            (key("comment-yellow"), [1_f64, 0.82, 0.]),
            (key("comment-red"), [0.85, 0.16, 0.2]),
            (key("comment-blue"), [0.1, 0.42, 0.8]),
        ]
        .map(|(label, rgb)| {
            let [r, g, b] = rgb.map(|value| value as f32);
            tools::swatch(
                label,
                tr(label),
                Rgba { r, g, b, a: 1. }.into(),
                selected.color == Some([r, g, b]),
                p,
                cx,
            )
            .on_click(cx.listener(move |workspace, _, _, cx| {
                workspace.style_selected_comment(Some(rgb), None, cx)
            }))
        });
        let opacities = [
            (key("comment-opacity-half"), 0.5),
            (key("comment-opacity-full"), 1.),
        ]
        .map(|(label, value)| {
            let active = opacity == Some(value);
            button(label, p, cx)
                .label_text(tr(label), cx)
                .tooltip(tr(label))
                .selected(active)
                .toggled(active)
                .on_click(cx.listener(move |workspace, _, _, cx| {
                    workspace.style_selected_comment(None, Some(value), cx);
                }))
        });
        tools::section(tr("pdf-tools-comment-style"), p, cx)
            .child(tools::segments(p, colours))
            .child(tools::segments(p, opacities))
    }

    fn change_comment(
        &mut self,
        id: DocId,
        generation: u64,
        key: &str,
        action: ThreadAction,
        cx: &mut Context<Self>,
    ) {
        let Some((page, index)) = self.comment_location(id, generation, key) else {
            return;
        };
        let Some(doc) = self.session.get(id) else {
            return;
        };
        let edit = match action {
            ThreadAction::Delete => Edit::DeleteAnnotation { page, index },
            ThreadAction::Resolve => {
                let groups = comment_groups(&doc.info.annotations);
                let Some((_, group)) = groups
                    .iter()
                    .find(|(root, _)| root.page == page && root.index == index)
                else {
                    return;
                };
                Edit::SetAnnotationStatus {
                    page,
                    index,
                    state: if resolved(group) {
                        ReviewState::None
                    } else {
                        ReviewState::Completed
                    },
                    author: cx.global::<Interface>().comment_author(),
                }
            }
            _ => return,
        };
        self.comments.expanded = false;
        if self
            .comments
            .draft
            .as_ref()
            .is_some_and(|draft| draft.doc == id && draft.thread.as_deref() == Some(key))
        {
            self.comments.draft = None;
        }
        if matches!(&edit, Edit::DeleteAnnotation { .. }) {
            if self.apply_edit(id, edit, page, cx) {
                self.comments.selected = None;
            }
        } else {
            self.edit_selected_comment(id, page, index, edit, cx);
        }
    }
}

fn comment_groups(annotations: &[Annotation]) -> Vec<(&Annotation, Vec<&Annotation>)> {
    let tops = thread_tops(annotations);
    let mut groups: HashMap<_, Vec<_>> = HashMap::new();
    for annotation in annotations
        .iter()
        .filter(|annotation| !annotation.fill_sign && !annotation.grouped)
    {
        let key = (annotation.page, annotation.index);
        groups
            .entry(tops.get(&key).copied().unwrap_or(key))
            .or_default()
            .push(annotation);
    }
    annotations
        .iter()
        .filter(|root| root.is_comment() && !root.fill_sign && !root.grouped)
        .filter_map(|root| {
            groups
                .remove(&(root.page, root.index))
                .map(|group| (root, group))
        })
        .collect()
}

fn resolved(annotations: &[&Annotation]) -> bool {
    annotations
        .iter()
        .rev()
        .find_map(|annotation| annotation.state.as_deref())
        == Some("Completed")
}

fn comment<'a>(annotation: &'a Annotation, unknown: &'a str) -> Comment<'a> {
    Comment {
        author: annotation
            .author
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(unknown),
        text: annotation
            .contents
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_default(),
    }
}

fn annotation_kind(annotation: &Annotation) -> Kind {
    match annotation.subtype.as_str() {
        "Text" => Kind::Note,
        "Highlight" => Kind::Highlight,
        "Underline" | "Squiggly" => Kind::Underline,
        "StrikeOut" => Kind::Strike,
        "FreeText" => Kind::TextBox,
        "Ink" => Kind::Ink,
        "Stamp" => Kind::Stamp,
        "Line" | "Square" | "Circle" | "Polygon" | "PolyLine" => Kind::Shape,
        _ => Kind::Other,
    }
}

fn annotation_time(doc: &Document, root: &Annotation) -> comments::CommentTime {
    let relative = doc
        .comment_props(root.page, root.index)
        .and_then(|props| props.modified)
        .and_then(|raw| pdf_date(&raw));
    relative.unwrap_or_else(|| {
        root.modified
            .as_ref()
            .filter(|date| !date.is_empty())
            .map_or(comments::CommentTime::Unknown, |date| {
                comments::CommentTime::Unparsed(date.clone().into())
            })
    })
}

fn pdf_date(raw: &str) -> Option<comments::CommentTime> {
    use chrono::{DateTime, NaiveDateTime, Utc, offset::TimeZone as _};
    if let Ok(date) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(comments::CommentTime::Date(date.to_utc()));
    }
    let raw = raw.strip_prefix("D:").unwrap_or(raw);
    let date = NaiveDateTime::parse_from_str(raw.get(..14)?, "%Y%m%d%H%M%S").ok()?;
    let time = match raw.get(14..)? {
        "Z" => Utc.from_utc_datetime(&date),
        offset if offset.starts_with(['+', '-']) => DateTime::parse_from_str(
            &format!("{date} {}", offset.replace('\'', "")),
            "%Y-%m-%d %H:%M:%S %z",
        )
        .ok()?
        .to_utc(),
        _ => return None,
    };
    Some(comments::CommentTime::Date(time))
}

#[cfg(all(target_os = "macos", feature = "layout-capture"))]
impl Workspace {
    pub(super) fn type_capture_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = &self.comments.draft {
            draft.input.update(cx, |input, cx| {
                input.set_value(tr("capture-comment"), window, cx)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::pdf_date;
    use shell::comments::CommentTime;

    #[test]
    fn comment_dates_keep_pdf_timezone_offsets() {
        let Some(CommentTime::Date(time)) = pdf_date("D:20261202201004+01'30'") else {
            panic!("valid PDF date");
        };
        assert_eq!(time.to_rfc3339(), "2026-12-02T18:40:04+00:00");
        assert!(pdf_date("D:20261202").is_none());
    }
}
