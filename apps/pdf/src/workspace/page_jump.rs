use fluent_bundle::FluentArgs;
use gpui_kit::{
    component::{
        Disableable,
        input::{Input, InputEvent, InputState},
    },
    prelude::*,
    *,
};
use pdfcraft_engine::DocId;
use pdfcraft_render::PageInfo;
use shell::{
    icons::regular,
    l10n::key,
    metrics,
    palette::Palette,
    widgets::{ButtonLabel as _, button, icon},
};

use super::Workspace;
use crate::l10n::{tr, tr_args};

pub(super) struct PageJump {
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl PageJump {
    pub(super) fn focused(&self, window: &Window, cx: &App) -> bool {
        self.input
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
    }
}

fn resolve_page(pages: &[PageInfo], query: &str) -> Option<usize> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    pages
        .iter()
        .position(|page| page.label == query)
        .or_else(|| {
            query
                .parse::<usize>()
                .ok()?
                .checked_sub(1)
                .filter(|&page| page < pages.len())
        })
}

impl Workspace {
    pub(super) fn open_page_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.current_page() else {
            return;
        };
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return;
        };
        let label = doc.info.pages[page].label.clone();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(label));
        let subscription =
            cx.subscribe_in(
                &input,
                window,
                |workspace, _, event, window, cx| match event {
                    InputEvent::PressEnter { .. } => workspace.confirm_page_jump(window, cx),
                    InputEvent::Blur => {
                        workspace.page_jump = None;
                        cx.notify();
                    }
                    _ => (),
                },
            );
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.page_jump = Some(PageJump {
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn confirm_page_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), Some(jump)) = (self.active, &self.page_jump) else {
            return;
        };
        if let Some(page) = self
            .session
            .get(id)
            .and_then(|doc| resolve_page(&doc.info.pages, &jump.input.read(cx).value()))
        {
            self.page_jump = None;
            self.go_to(id, page, window, cx);
            self.status = None;
        } else {
            self.status = Some(tr("page-not-found"));
        }
        cx.notify();
    }

    fn step_page(&mut self, id: DocId, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.active == Some(id)
            && let Some(page) = self
                .current_page()
                .and_then(|page| page.checked_add_signed(step))
        {
            self.go_to(id, page, window, cx);
        }
    }

    pub(super) fn page_control(
        &self,
        indicator: SharedString,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        if let Some(jump) = &self.page_jump {
            return div()
                .w(px(100.))
                .on_key_down(cx.listener(|workspace, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        workspace.page_jump = None;
                        workspace.focus.focus(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(
                    Input::new(&jump.input)
                        .accessibility_id("pdf-page-jump-input")
                        .aria_label(tr("go-to-page")),
                )
                .into_any_element();
        }
        let mut args = FluentArgs::new();
        args.set("location", indicator.as_ref());
        let picker_label = tr_args("pdf-page-picker-label", &args);
        let picker = button("pdf-page-jump", p, cx)
            .accessibility_id("pdf-page-jump")
            .tooltip(tr("go-to-page"))
            .label_text(indicator, cx)
            .accessibility_label(picker_label)
            .on_click(cx.listener(|workspace, _, window, cx| workspace.open_page_jump(window, cx)));
        let Some((id, doc, page)) = self
            .active
            .and_then(|id| Some((id, self.session.get(id)?, self.current_page()?)))
        else {
            return picker.into_any_element();
        };
        let step = |name, glyph, delta, disabled| {
            let label = tr(name);
            button(name, p, cx)
                .accessibility_id(name)
                .accessibility_label(label.clone())
                .tooltip(label)
                .size(metrics::control_mini())
                .p(Pixels::ZERO)
                .child(icon(glyph, metrics::SMALL_ICON, p.ink))
                .disabled(disabled)
                .on_click(cx.listener(move |workspace, _, window, cx| {
                    workspace.step_page(id, delta, window, cx);
                }))
        };
        div()
            .flex()
            .items_center()
            .child(step(
                key("pdf-previous-page"),
                regular::CHEVRON_LEFT,
                -1,
                page == 0,
            ))
            .child(picker)
            .child(step(
                key("pdf-next-page"),
                regular::CHEVRON_RIGHT,
                1,
                page + 1 == doc.info.pages.len(),
            ))
            .into_any_element()
    }
}
