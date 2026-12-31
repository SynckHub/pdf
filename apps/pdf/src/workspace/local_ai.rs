use gpui_kit::{prelude::*, *};
use pdfcraft_engine::{
    DocId,
    find_replace::{Replace, Which},
};
use pdfcraft_render::PageRenderer;
use shell::{
    local_ai::{self, Action, Availability, Error, Event, Panel},
    palette::Palette,
};

use super::{Ribbon, Workspace};
use crate::reader::{TextSelection, text_request};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    doc: DocId,
    generation: u64,
    selection: TextSelection,
}

pub(super) struct SelectionAction {
    target: Target,
    panel: Entity<Panel>,
    edit: Option<EditTarget>,
    _subscription: Subscription,
    _reading: Task<()>,
}

pub(super) struct EditTarget {
    page: usize,
    which: Which,
    source: String,
}

impl EditTarget {
    fn query(&self, with: &str) -> Replace {
        Replace {
            find: self.source.clone(),
            with: with.to_owned(),
            case_sensitive: true,
            whole_words: false,
        }
    }
}

pub(super) fn read_selection(
    selection: TextSelection,
    renderer: &mut PageRenderer,
    rewrite: bool,
) -> Result<(String, Option<EditTarget>), Error> {
    let mut source = String::new();
    let mut edit = None;
    for page in selection.pages() {
        let text = renderer
            .render(text_request(page))
            .text
            .ok_or(Error::ReadSelection)?;
        if text.truncated {
            return Err(Error::TooLong);
        }
        let glyphs = selection.glyphs(page, &text);
        if glyphs.is_empty() {
            continue;
        }
        let part = text.text_of(glyphs.clone());
        if !source.is_empty() {
            source.push_str("\n\n");
        }
        source.push_str(&part);
        if source.len() > local_ai::MAX_SELECTION_BYTES {
            return Err(Error::TooLong);
        }
        // PdfCraft locates a match from its glyph geometry and text. Require
        // an exact, unique match on the selected page before asking it to edit.
        if rewrite
            && selection.pages().start() == selection.pages().end()
            && text.find_opts_limited(&part, true, false, 2).as_slice() == [glyphs.clone()]
        {
            let center = |index: usize| {
                let [left, top, right, bottom] = text.glyphs[index].rect;
                [(left + right) / 2., (top + bottom) / 2.]
            };
            edit = Some(EditTarget {
                page,
                which: Which::At {
                    page,
                    start: center(glyphs.start),
                    end: center(glyphs.end - 1),
                },
                source: part,
            });
        }
    }
    Ok((source, edit))
}

impl Workspace {
    fn ai_target(&self) -> Option<Target> {
        if self.window_state.ribbon == Ribbon::Organize {
            return None;
        }
        let (doc, selection) = self.active_text_selection()?;
        let document = self.session.get(doc)?;
        document.allows_copying().then(|| Target {
            doc,
            generation: document.edit_generation(),
            selection,
        })
    }

    pub(super) fn sync_local_ai(&mut self) {
        if self
            .local_ai
            .as_ref()
            .is_some_and(|action| self.ai_target() != Some(action.target))
        {
            self.local_ai = None;
        }
    }

    pub(super) fn local_ai_panel(&self) -> Option<Entity<Panel>> {
        self.local_ai.as_ref().map(|draft| draft.panel.clone())
    }

    pub(crate) fn local_ai_controls(p: Palette, cx: &Context<Self>) -> [AnyElement; 2] {
        let host = cx.weak_entity();
        local_ai::controls(
            move |action, window, cx| {
                let _ = host.update(cx, |workspace, cx| {
                    workspace.start_local_ai(action, window, cx)
                });
            },
            p,
            cx,
        )
    }

    fn start_local_ai(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if local_ai::system().availability() != Availability::Ready {
            return;
        }
        self.open_local_ai(action, Panel::new(action), window, cx);
    }

    pub(super) fn open_local_ai(
        &mut self,
        action: Action,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.ai_target() else {
            return;
        };
        let doc = self.session.get(target.doc).unwrap();
        let config = self
            .session
            .render_config(target.doc)
            .expect("open document");
        let bytes = doc.display.clone();
        let rewrite = action == Action::Rewrite && doc.allows_modification();
        let text = cx.background_executor().spawn(async move {
            read_selection(
                target.selection,
                &mut PageRenderer::new(bytes, config),
                rewrite,
            )
        });
        let panel = cx.new(|_| panel);
        let reading = cx.spawn_in(window, async move |entity, cx| {
            let result = text.await;
            let _ = entity.update_in(cx, |workspace, window, cx| {
                workspace.finish_ai_selection(target, result, window, cx);
            });
        });
        let _subscription =
            cx.subscribe_in(&panel, window, |workspace, panel, event, window, cx| {
                if workspace
                    .local_ai
                    .as_ref()
                    .is_none_or(|action| action.panel != *panel)
                {
                    return;
                }
                match event {
                    Event::Close => {
                        workspace.local_ai = None;
                        window.focus(&workspace.focus, cx);
                        cx.notify();
                    }
                    Event::Accept(replacement) => {
                        workspace.accept_local_ai(replacement, window, cx)
                    }
                }
            });
        self.local_ai = Some(SelectionAction {
            target,
            panel,
            edit: None,
            _subscription,
            _reading: reading,
        });
        cx.notify();
    }

    fn finish_ai_selection(
        &mut self,
        target: Target,
        result: Result<(String, Option<EditTarget>), Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ai_target() != Some(target) {
            self.sync_local_ai();
            cx.notify();
            return;
        }
        let Some(action) = self
            .local_ai
            .as_mut()
            .filter(|action| action.target == target)
        else {
            return;
        };
        let text = result.map(|(source, edit)| {
            let doc = self.session.get(target.doc).unwrap();
            action.edit = edit.filter(|edit| {
                doc.plan_replace(&[edit.page], &edit.query(&source), edit.which, None)
                    .is_ok_and(|plan| plan.replaced == 1)
            });
            source
        });
        action.panel.update(cx, |panel, cx| {
            panel.selection(text, action.edit.is_some(), window, cx)
        });
    }

    fn accept_local_ai(&mut self, replacement: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_local_ai();
        let Some(action) = self.local_ai.as_ref() else {
            return;
        };
        let Some(edit) = action.edit.as_ref() else {
            return;
        };
        let id = action.target.doc;
        let page = edit.page;
        let plan = self
            .session
            .get(id)
            .unwrap()
            .plan_replace(&[page], &edit.query(replacement), edit.which, None)
            .ok()
            .and_then(|plan| plan.edit);
        if let Some(edit) = plan {
            if self.apply_edit(id, edit, page, cx) {
                self.local_ai = None;
                window.focus(&self.focus, cx);
                cx.notify();
            }
        } else {
            action.panel.update(cx, Panel::copy_only);
        }
    }
}

#[cfg(test)]
mod tests;
