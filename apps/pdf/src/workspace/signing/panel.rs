use fluent_bundle::FluentArgs;
use gpui_kit::{base::Disableable as _, prelude::*, *};
use pdfcraft_engine::{DocId, Document, sign::Modification};
use shell::{
    metrics,
    palette::Palette,
    scrollbar::PanelList,
    widgets::{ButtonLabel as _, banner, button},
};

use super::{Panel, Workspace, platform, tr, tr_args, validation::*};

mod revision;

pub(super) struct Validation {
    pub key: (DocId, u64),
    pub reports: Option<Vec<Report>>,
    pub checking_revocation: bool,
    pub checked_revocation: bool,
    pub task: Option<Task<()>>,
}

impl Workspace {
    pub(in crate::workspace) fn validate_signatures(
        &mut self,
        online: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self
            .active
            .and_then(|id| self.session.get(id))
            .filter(|doc| doc.is_signed())
        else {
            self.signing.validated = None;
            return;
        };
        let key = (doc.id, doc.edit_generation());
        if self.signing.validated.as_ref().is_some_and(|validation| {
            validation.key == key
                && (!online || validation.checking_revocation || validation.reports.is_none())
        }) {
            return;
        }
        let input = ValidationInput::new(doc);
        let mut previous = self.signing.validated.take().filter(|v| v.key == key);
        self.signing.validated = Some(Validation {
            key,
            reports: previous.as_mut().and_then(|v| v.reports.take()),
            checking_revocation: online,
            checked_revocation: false,
            task: None,
        });
        let task = cx
            .background_executor()
            .spawn(async move { input.validate(online, platform::evaluate) });
        let update = cx.spawn(async move |entity, cx| {
            let reports = task.await;
            let _ = entity.update(cx, |workspace, cx| {
                if let Some(view) = workspace
                    .signing
                    .validated
                    .as_mut()
                    .filter(|v| v.key == key)
                {
                    view.reports = Some(reports);
                    view.checking_revocation = false;
                    view.checked_revocation = online;
                    view.task = None;
                    cx.notify();
                }
            });
        });
        if let Some(view) = &mut self.signing.validated {
            view.task = Some(update);
        }
    }

    pub(in crate::workspace) fn signature_banner(
        &self,
        p: Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let validation = self.signing.validated.as_ref()?;
        let reports = validation.reports.as_deref();
        let verdict = reports
            .into_iter()
            .flatten()
            .map(|report| report.verdict)
            .max_by_key(|verdict| verdict.severity());
        let status = if let Some(verdict) = verdict {
            let mut args = FluentArgs::new();
            args.set("count", reports.unwrap_or_default().len());
            args.set("status", tr(verdict.label()).to_string());
            tr_args("pdf-signatures-banner", &args)
        } else {
            tr("pdf-signatures-checking")
        };
        Some(
            banner(p)
                .justify_between()
                .child(div().text_color(p.muted).child(status))
                .child(
                    button("pdf-signatures-banner", p, cx)
                        .h(metrics::control_mini())
                        .label_text(tr("pdf-signatures"), cx)
                        .on_click(cx.listener(|workspace, _, window, cx| {
                            workspace.click_panel(Panel::Signatures, window, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    pub(in crate::workspace) fn signatures_panel(
        &self,
        doc: &Document,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let validation = self.signing.validated.as_ref();
        let reports = validation.and_then(|v| v.reports.as_deref());
        let mut body = div()
            .id("pdf-signatures-controls")
            .flex()
            .flex_col()
            .p(metrics::S12)
            .gap(metrics::S12);
        if let Some(reports) = reports {
            body = body.children(reports.iter().enumerate().map(|(index, report)| {
                let info = &report.info;
                let diagnostic = report.diagnostic();
                let id = doc.id;
                let generation = doc.edit_generation();
                let revision = info.revision;
                let len = info.signed_len;
                let mut rev = FluentArgs::new();
                rev.set("revision", revision);
                let signer = info.signer.as_ref().map_or_else(
                    || tr("pdf-signature-unknown-signer"),
                    |name| name.clone().into(),
                );
                let time = info
                    .timestamp_time
                    .or(info.signing_time)
                    .map(|time| SharedString::from(time.to_string()))
                    .or_else(|| info.date.as_ref().map(|date| date.clone().into()));
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::S4)
                    .pb(metrics::S8)
                    .border_b_1()
                    .border_color(p.border)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(signer))
                    .child(div().child(diagnostic.summary()))
                    .children(diagnostic.details_button(("pdf-signature-details", index), p, cx))
                    .children(time.map(|time| div().text_color(p.muted).child(time)))
                    .when(
                        matches!(info.modification, Modification::Allowed(_)),
                        |row| {
                            row.child(
                                div()
                                    .text_color(p.muted)
                                    .child(tr("pdf-signature-permitted-changes")),
                            )
                        },
                    )
                    .when(
                        report.verdict == Verdict::Valid && !report.revocation_known,
                        |row| {
                            row.child(div().text_color(p.muted).child(
                                if validation.is_some_and(|v| v.checked_revocation) {
                                    tr("pdf-signature-revocation-unknown")
                                } else {
                                    tr("pdf-signature-revocation-offline")
                                },
                            ))
                        },
                    )
                    .when(
                        info.modification != Modification::None && len > 0 && len < doc.bytes.len(),
                        |row| {
                            row.child(
                                button(("pdf-signed-revision", index), p, cx)
                                    .label_text(tr_args("pdf-view-signed-revision", &rev), cx)
                                    .on_click(cx.listener(move |workspace, _, _, cx| {
                                        workspace.open_signed_revision(
                                            id, generation, revision, len, cx,
                                        );
                                    })),
                            )
                        },
                    )
            }));
            body = body.child(
                button("pdf-check-revocation", p, cx)
                    .label_text(
                        if validation.is_some_and(|v| v.checking_revocation) {
                            tr("pdf-signature-checking-revocation")
                        } else {
                            tr("pdf-check-revocation")
                        },
                        cx,
                    )
                    .disabled(validation.is_some_and(|v| v.checking_revocation))
                    .on_click(
                        cx.listener(|workspace, _, _, cx| workspace.validate_signatures(true, cx)),
                    ),
            );
        } else {
            body = body.child(if doc.is_signed() {
                tr("pdf-signatures-checking")
            } else {
                tr("pdf-signatures-empty")
            });
        }
        PanelList::new("pdf-signatures-scroll", body)
            .tracked(&self.signing.validation_scroll)
            .into_any_element()
    }
}
