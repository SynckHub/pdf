use gpui_kit::{
    base::Disableable as _,
    component::{checkbox::Checkbox, scroll::ScrollableElement as _},
};
use shell::{
    picker::{OverlayFrame, overlay},
    widgets::primary_button,
};

use super::*;

impl Workspace {
    pub(in crate::workspace) fn dialog_overlay(
        &self,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.dialogs.dialog.as_ref()?;
        let (title, body, accept) = match dialog {
            Dialog::Crop(crop) => (key("crop-pages"), self.crop_body(crop, p, window, cx), true),
            Dialog::Resize(resize) => (key("resize-pages"), self.resize_body(resize, cx), true),
            Dialog::Replace(replace) => (
                key("replace-pages"),
                self.replace_body(replace, p, cx),
                replace.ready(),
            ),
            Dialog::Export {
                kind,
                source,
                result,
                filing,
            } => (
                kind.title(),
                self.export_body(kind, source, result.as_ref(), *filing, p, cx),
                result
                    .as_ref()
                    .is_some_and(|output| output.can_save(*filing)),
            ),
        };
        let save = match dialog {
            Dialog::Crop(_) => "crop-now",
            Dialog::Resize(_) => "resize-now",
            Dialog::Replace(_) => "replace-now",
            Dialog::Export { .. } => "pdf-copy-save",
        };
        let busy = self.dialogs.busy.is_some();
        let content =
            div()
                .id("pdf-dialog-dialog")
                .test_support()
                .flex()
                .flex_col()
                .max_h(window.viewport_size().height - metrics::S32)
                .gap(metrics::DIALOG_GAP)
                .p(metrics::DIALOG_PAD)
                .text_color(p.ink)
                .child(
                    div()
                        .text_size(metrics::text(cx))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr(title)),
                )
                .child(
                    div()
                        .id("pdf-dialog-body")
                        .min_h(Pixels::ZERO)
                        .max_h(metrics::RECOVERY_MAX_HEIGHT)
                        .overflow_y_scroll()
                        .track_scroll(&self.dialogs.scroll)
                        .vertical_scrollbar(&self.dialogs.scroll)
                        .child(body)
                        .children(self.dialogs.busy.clone().map(|message| {
                            div().pt(metrics::S8).text_color(p.muted).child(message)
                        }))
                        .children(self.dialogs.error.as_ref().map(|error| {
                            div()
                                .pt(metrics::S8)
                                .flex()
                                .items_center()
                                .gap(metrics::S8)
                                .child(div().flex_1().text_color(p.markup).child(error.summary()))
                                .children(error.details_button("pdf-copy-details", p, cx))
                        })),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(metrics::S8)
                        .child(
                            button("pdf-dialog-close", p, cx)
                                .label_text(tr("cancel"), cx)
                                .disabled(busy)
                                .on_click(cx.listener(|workspace, _, window, cx| {
                                    workspace.close_dialog(window, cx)
                                })),
                        )
                        .when(
                            accept || !matches!(dialog, Dialog::Export { .. }),
                            |footer| {
                                footer.child(
                                    primary_button("pdf-dialog-save", p, cx)
                                        .label_text(tr(save), cx)
                                        .disabled(busy || !accept)
                                        .on_click(cx.listener(|workspace, _, window, cx| {
                                            match &workspace.dialogs.dialog {
                                                Some(Dialog::Crop(_)) => {
                                                    workspace.crop_pages(window, cx)
                                                }
                                                Some(Dialog::Resize(_)) => {
                                                    workspace.resize_pages(window, cx)
                                                }
                                                Some(Dialog::Replace(_)) => {
                                                    workspace.replace_pages(window, cx)
                                                }
                                                Some(Dialog::Export {
                                                    result: Some(output),
                                                    ..
                                                }) => {
                                                    if let Some(bytes) = output.bytes.clone() {
                                                        workspace.save_export(bytes, window, cx);
                                                    }
                                                }
                                                _ => {}
                                            }
                                        })),
                                )
                            },
                        ),
                );
        Some(
            overlay(
                OverlayFrame {
                    title: tr(title),
                    anchored: false,
                    width: metrics::DIALOG_M,
                    focus: &self.dialogs.focus,
                    content: content.into_any_element(),
                },
                p,
                |_, _, _| {},
                cx.listener(|workspace, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        workspace.close_dialog(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }),
            )
            .into_any_element(),
        )
    }

    fn export_body(
        &self,
        kind: &Export,
        source: &Path,
        result: Option<&export::PreparedCopy>,
        filing: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(metrics::S8)
            .child(
                div()
                    .text_color(p.muted)
                    .truncate()
                    .child(file_name(source)),
            )
            .when(matches!(kind, Export::PdfA), |body| {
                body.child(
                    Checkbox::new("pdf-filing-profile")
                        .label(tr("pdf-filing-profile"))
                        .checked(filing)
                        .disabled(self.dialogs.busy.is_some())
                        .on_change(cx.listener(|workspace, value: &bool, _, cx| {
                            if let Some(Dialog::Export { filing, .. }) =
                                &mut workspace.dialogs.dialog
                            {
                                *filing = *value;
                                cx.notify();
                            }
                        })),
                )
            })
            .when_some(result, |body, output| {
                body.child(output.detail.clone())
                    .when(filing, |body| {
                        body.child(if output.can_save(true) {
                            tr("pdf-filing-passed")
                        } else {
                            tr("pdf-filing-failed")
                        })
                        .children(
                            output
                                .filing_issues
                                .iter()
                                .map(|issue| div().child(issue.summary())),
                        )
                    })
                    .when(
                        matches!(kind, Export::Reduce) && output.bytes.is_none(),
                        |body| body.child(tr("pdf-reduced-no-savings")),
                    )
                    .when(!output.issues.is_empty(), |body| {
                        body.child(
                            div()
                                .id("pdf-pdfa-issues")
                                .border(metrics::SEPARATOR)
                                .border_color(p.border)
                                .rounded(metrics::RADIUS)
                                .px(metrics::S12)
                                .children(output.issues.iter().map(|issue| {
                                    let mut args = FluentArgs::new();
                                    args.set("message", issue.message.as_str());
                                    args.set("clause", issue.clause);
                                    let description = if let Some(page) = issue.page {
                                        args.set("page", page + 1);
                                        tr_args("pdf-pdfa-page-issue", &args)
                                    } else {
                                        tr_args("pdf-pdfa-issue", &args)
                                    };
                                    div()
                                        .py(metrics::S6)
                                        .text_size(metrics::text_small(cx))
                                        .child(description)
                                })),
                        )
                    })
            })
    }
}
