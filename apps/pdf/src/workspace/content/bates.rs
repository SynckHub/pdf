use gpui_kit::{
    base::{Disableable as _, StepAction},
    component::input::{InputState, MaskPattern},
    prelude::*,
    *,
};
use pdfcraft_engine::{DocId, Document, Edit, HeaderFooter};
use shell::{
    metrics,
    palette::Palette,
    panels::tools,
    widgets::{ButtonLabel as _, button, input, primary_button},
};

use super::super::Workspace;
use crate::l10n::tr;
use shell::l10n::key;

pub(super) struct BatesDraft {
    pub(super) doc: DocId,
    start: Entity<InputState>,
    digits: Entity<InputState>,
    prefix: Entity<InputState>,
    suffix: Entity<InputState>,
}

impl BatesDraft {
    fn fields(&self) -> [(&'static str, &Entity<InputState>); 4] {
        [
            (key("pdf-bates-start"), &self.start),
            (key("pdf-bates-digits"), &self.digits),
            (key("pdf-bates-prefix"), &self.prefix),
            (key("pdf-bates-suffix"), &self.suffix),
        ]
    }

    pub(super) fn input_focused(&self, window: &Window, cx: &App) -> bool {
        self.fields()
            .into_iter()
            .any(|(_, field)| field.read(cx).focus_handle(cx).contains_focused(window, cx))
    }
}

impl Workspace {
    pub(in crate::workspace) fn bates_controls(
        &self,
        doc: &Document,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let body = div().flex().flex_col().gap(metrics::S4);
        let Some(draft) = self
            .content
            .bates
            .as_ref()
            .filter(|draft| draft.doc == doc.id)
        else {
            return body.child(
                tools::action("pdf-bates-numbering", tr("pdf-bates-numbering"), p, cx)
                    .disabled(!doc.allows_modification() || doc.info.pages.is_empty())
                    .on_click(
                        cx.listener(|workspace, _, window, cx| workspace.start_bates(window, cx)),
                    ),
            );
        };
        body.child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr("pdf-bates-title")),
        )
        .children(draft.fields().map(|(key, field)| {
            let label = tr(key);
            let max = match key {
                "pdf-bates-start" => Some(u64::MAX),
                "pdf-bates-digits" => Some(15),
                _ => None,
            };
            let control = if let Some(max) = max {
                let min = u64::from(max == 15);
                tools::number(field, label.clone(), p, cx, move |value, direction| {
                    let current = value.parse::<u64>().ok()?;
                    let next = match direction {
                        StepAction::Increment => current.saturating_add(1),
                        StepAction::Decrement => current.saturating_sub(1),
                    };
                    Some(next.clamp(min, max).to_string())
                })
                .into_any_element()
            } else {
                input(field, cx)
                    .accessibility_id(key)
                    .aria_label(label.clone())
                    .into_any_element()
            };
            tools::field(label, div().id(key).test_support().child(control), p, cx)
        }))
        .child(
            div()
                .flex()
                .gap(metrics::S4)
                .child(
                    primary_button("pdf-apply-bates", p, cx)
                        .label_text(tr("pdf-apply-bates"), cx)
                        .disabled(doc.info.pages.is_empty())
                        .on_click(cx.listener(|workspace, _, window, cx| {
                            workspace.apply_bates(window, cx)
                        })),
                )
                .child(
                    button("pdf-cancel-bates", p, cx)
                        .label_text(tr("cancel"), cx)
                        .on_click(cx.listener(|workspace, _, window, cx| {
                            workspace.close_bates(window, cx)
                        })),
                ),
        )
    }

    pub(in crate::workspace) fn start_bates(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.active else { return };
        if let Some(draft) = self.content.bates.as_ref().filter(|draft| draft.doc == doc) {
            draft.start.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        let mut field = |value| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx).mask_pattern(MaskPattern::None);
                state.set_value(value, window, cx);
                state
            })
        };
        let draft = BatesDraft {
            doc,
            start: field("1"),
            digits: field("6"),
            prefix: field(""),
            suffix: field(""),
        };
        draft.start.read(cx).focus_handle(cx).focus(window, cx);
        self.content.bates = Some(draft);
        self.status = None;
        cx.notify();
    }

    fn apply_bates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self
            .content
            .bates
            .as_ref()
            .filter(|draft| Some(draft.doc) == self.active)
        else {
            return;
        };
        let Some(doc) = self.session.get(draft.doc) else {
            return;
        };
        let start = draft.start.read(cx).value();
        let digits = draft.digits.read(cx).value();
        let (Ok(start), Ok(digits @ 1..=15)) =
            (start.trim().parse::<u64>(), digits.trim().parse::<u8>())
        else {
            self.status = Some(tr("pdf-bates-invalid-number"));
            cx.notify();
            return;
        };
        let prefix = draft.prefix.read(cx).value();
        let suffix = draft.suffix.read(cx).value();
        if [prefix.as_ref(), suffix.as_ref()]
            .into_iter()
            .any(|text| text.contains(['<', '>', '#']) || text.chars().any(char::is_control))
        {
            self.status = Some(tr("pdf-bates-invalid-text"));
            cx.notify();
            return;
        }

        let mut settings = HeaderFooter {
            ..HeaderFooter::default()
        };
        // The engine expands the Bates token in the right footer for each page.
        settings.text[5] = format!("<<Bates Number#{digits}#{start}#{prefix}#{suffix}>>");
        let edit = Edit::Batch {
            label: tr("pdf-bates-numbering").to_string(),
            edits: vec![Edit::AddHeaderFooter {
                pages: (0..doc.info.pages.len()).collect(),
                settings,
                replace: false,
            }],
        };
        if self.apply_edit(doc.id, edit, self.current_page().unwrap_or(0), cx) {
            self.close_bates(window, cx);
        }
    }

    fn close_bates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.content.bates = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }
}
