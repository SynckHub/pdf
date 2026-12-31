use gpui_kit::component::input::InputState;
use pdfcraft_engine::find_replace::{Replace, Which};
use shell::widgets::input;

use super::*;

pub(super) struct ReplaceDraft {
    doc: DocId,
    find: Entity<InputState>,
    with: Entity<InputState>,
    case_sensitive: bool,
    whole_words: bool,
}

impl ReplaceDraft {
    pub(super) fn focused(&self, window: &Window, cx: &App) -> bool {
        [&self.find, &self.with]
            .iter()
            .any(|field| field.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    pub(super) fn document(&self) -> DocId {
        self.doc
    }
}

impl Workspace {
    pub(super) fn replace_controls(&self, doc: &Document, p: Palette, cx: &Context<Self>) -> Div {
        use gpui_kit::component::Selectable as _;
        let draft = self
            .content
            .replace
            .as_ref()
            .filter(|draft| draft.doc == doc.id);
        div()
            .flex()
            .flex_col()
            .gap(metrics::S4)
            .child(
                tools::action("start-replace-text", tr("find-replace"), p, cx).on_click(
                    cx.listener(|workspace, _, window, cx| workspace.start_replace(window, cx)),
                ),
            )
            .when_some(draft, |body, draft| {
                body.child(
                    input(&draft.find, cx)
                        .accessibility_id("pdf-find-text")
                        .aria_label(tr("replace-find")),
                )
                .child(
                    div()
                        .id("pdf-replace-text")
                        .test_support()
                        .child(input(&draft.with, cx).aria_label(tr("replace-with"))),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(metrics::S4)
                        .child(
                            button("replace-match-case", p, cx)
                                .label_text(tr("replace-match-case"), cx)
                                .selected(draft.case_sensitive)
                                .on_click(cx.listener(|workspace, _, _, cx| {
                                    if let Some(draft) = workspace.content.replace.as_mut() {
                                        draft.case_sensitive = !draft.case_sensitive;
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            button("replace-whole-word", p, cx)
                                .label_text(tr("replace-whole-word"), cx)
                                .selected(draft.whole_words)
                                .on_click(cx.listener(|workspace, _, _, cx| {
                                    if let Some(draft) = workspace.content.replace.as_mut() {
                                        draft.whole_words = !draft.whole_words;
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .child(
                    primary_button("replace-all-text", p, cx)
                        .label_text(tr("replace-all-text"), cx)
                        .on_click(
                            cx.listener(|workspace, _, _, cx| workspace.replace_all_text(cx)),
                        ),
                )
            })
    }

    pub(super) fn start_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active else { return };
        let find = cx.new(|cx| InputState::new(window, cx).placeholder(tr("replace-find")));
        let with = cx.new(|cx| InputState::new(window, cx).placeholder(tr("replace-with")));
        find.read(cx).focus_handle(cx).focus(window, cx);
        self.content.replace = Some(ReplaceDraft {
            doc,
            find,
            with,
            case_sensitive: false,
            whole_words: false,
        });
        cx.notify();
    }

    fn replace_all_text(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return;
        };
        let Some(draft) = self
            .content
            .replace
            .as_ref()
            .filter(|draft| draft.doc == doc.id)
        else {
            return;
        };
        let query = Replace {
            find: draft.find.read(cx).value().to_string(),
            with: draft.with.read(cx).value().to_string(),
            case_sensitive: draft.case_sensitive,
            whole_words: draft.whole_words,
        };
        if query.find.trim().is_empty() {
            self.status = Some(tr("replace-enter-text"));
            cx.notify();
            return;
        }
        let pages: Vec<_> = (0..doc.info.pages.len()).collect();
        let id = doc.id;
        let result = doc.plan_replace(&pages, &query, Which::All, None);
        match result {
            Ok(plan) => {
                let mut args = fluent_bundle::FluentArgs::new();
                args.set("replaced", plan.replaced);
                args.set("skipped", plan.skipped_total());
                if let Some(edit) = plan.edit {
                    let page = plan.pages.first().copied().unwrap_or(0);
                    if !self.apply_edit(id, edit, page, cx) {
                        return;
                    }
                }
                self.status = Some(crate::l10n::tr_args("replace-text-result", &args));
            }
            Err(error) => {
                let mut args = fluent_bundle::FluentArgs::new();
                args.set("error", crate::l10n::engine_message(error));
                self.status = Some(crate::l10n::tr_args("edit-error", &args));
            }
        }
        cx.notify();
    }
}
