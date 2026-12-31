use gpui_kit::{base::Disableable as _, component::input::InputState};
use pdfcraft_engine::{Edit, HeaderFooter, MarkKind, Protection, Watermark};
use shell::{
    panels::tools,
    scrollbar::PanelList,
    widgets::{input, primary_button},
};

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LegalDialog {
    Properties,
    HeaderFooter,
    Watermark,
    Passwords,
    OwnerPassword,
}

#[derive(Default)]
pub(super) struct PdfLegal {
    dialog: Option<LegalDraft>,
    audit: Option<AuditResult>,
    scroll: ScrollHandle,
}

struct LegalDraft {
    doc: DocId,
    generation: u64,
    kind: LegalDialog,
    fields: Vec<(&'static str, Entity<InputState>)>,
}

struct AuditResult {
    doc: DocId,
    generation: u64,
    findings: Vec<(usize, &'static str, String)>,
}

impl PdfLegal {
    pub(super) fn is_writing_in(&self, id: DocId) -> bool {
        self.dialog.as_ref().is_some_and(|draft| draft.doc == id)
    }

    pub(super) fn input_focused(&self, window: &Window, cx: &App) -> bool {
        self.dialog.as_ref().is_some_and(|draft| {
            draft
                .fields
                .iter()
                .any(|(_, field)| field.read(cx).focus_handle(cx).contains_focused(window, cx))
        })
    }

    pub(super) fn cancel(&mut self) {
        self.dialog = None;
    }
}

const METADATA: [(&str, &str); 4] = [
    ("Title", "pdf-property-title"),
    ("Author", "pdf-property-author"),
    ("Subject", "pdf-property-subject"),
    ("Keywords", "pdf-property-keywords"),
];

impl Workspace {
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn stage_legal_capture(
        &mut self,
        scene: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let dialog = match scene {
            "properties" => Some(LegalDialog::Properties),
            "header-footer" => Some(LegalDialog::HeaderFooter),
            "watermark" => Some(LegalDialog::Watermark),
            "passwords" => Some(LegalDialog::Passwords),
            "redaction" | "redaction-audit" | "redaction-before" | "redaction-handoff"
            | "bates" => None,
            _ => return false,
        };
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return false;
        };
        let Some(info) = doc.info.pages.first() else {
            return false;
        };
        let id = doc.id;
        let quad = info.view_rect_to_quad([74., 84., 365., 116.]);
        self.window_state.ribbon = super::Ribbon::Protect;
        self.show_panel(Panel::Protect, window, cx);
        self.zoom_pending = Some(Zoom::FitWidth);
        if scene == "redaction-before" {
            return true;
        }
        if let Some(dialog) = dialog {
            self.open_legal_dialog(dialog, window, cx);
        } else if scene == "bates" {
            self.start_bates(window, cx);
        } else {
            self.tool = Tool::Redact;
            self.annotate(
                id,
                0,
                pdfcraft_engine::Shape::Redact {
                    quads: vec![quad],
                    overlay: String::new(),
                    look: Default::default(),
                },
                String::new(),
                cx,
            );
            if scene == "redaction-audit" {
                self.audit_redactions(cx);
            } else if scene == "redaction-handoff"
                && let Some(path) = std::env::var_os("PDF_LAYOUT_CAPTURE")
                && let Some(doc) = self.session.get(id)
            {
                self.save_redacted_copy(
                    id,
                    doc.edit_generation(),
                    &PathBuf::from(path).with_extension("pdf"),
                    cx,
                );
            }
        }
        true
    }

    pub(super) fn legal_panel(
        &self,
        doc: &pdfcraft_engine::Document,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let editable = doc.allows_modification();
        let security = doc.security_summary();
        let can_change_security = doc.allows_security_change();
        let protected = security.is_some();
        let control = |kind, label| {
            tools::action(label, tr(label), p, cx).on_click(cx.listener(
                move |workspace, _, window, cx| workspace.open_legal_dialog(kind, window, cx),
            ))
        };
        let remove = |label, kind| {
            tools::action(label, tr(label), p, cx)
                .on_click(cx.listener(move |workspace, _, _, cx| workspace.remove_marks(kind, cx)))
        };
        let controls = tools::panel()
            .child(
                tools::section(tr("pdf-tools-security"), p, cx)
                    .when_some(security, |body, security| {
                        body.child(div().text_color(p.muted).child(security.method))
                    })
                    .when(can_change_security, |body| {
                        body.child(control(LegalDialog::Passwords, "pdf-set-passwords"))
                            .when(protected, |body| {
                                body.child(
                                    tools::action(
                                        "pdf-remove-passwords",
                                        tr("pdf-remove-passwords"),
                                        p,
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        |workspace, _, _, cx| workspace.remove_passwords(cx),
                                    )),
                                )
                            })
                    })
                    .when(doc.can_unlock(), |body| {
                        body.child(control(LegalDialog::OwnerPassword, "pdf-owner-unlock"))
                    }),
            )
            .when(doc.editable() || doc.allows_annotation(), |body| {
                body.child(
                    self.redaction_controls(doc, p, cx)
                        .when(doc.editable(), |body| {
                            body.child(
                                tools::action(
                                    "pdf-audit-redactions",
                                    tr("pdf-audit-redactions"),
                                    p,
                                    cx,
                                )
                                .on_click(
                                    cx.listener(|workspace, _, _, cx| {
                                        workspace.audit_redactions(cx)
                                    }),
                                ),
                            )
                        })
                        .child(self.audit_results(doc, p, cx)),
                )
            })
            .when(editable, |body| {
                body.child(
                    tools::section(tr("pdf-tools-page-marks"), p, cx)
                        .child(self.bates_controls(doc, p, cx))
                        .child(control(LegalDialog::HeaderFooter, "pdf-add-header-footer"))
                        .child(remove("pdf-remove-header-footer", MarkKind::HeaderFooter))
                        .child(control(LegalDialog::Watermark, "pdf-add-watermark"))
                        .child(remove("pdf-remove-watermarks", MarkKind::Watermark)),
                )
            })
            .child(
                tools::section(tr("pdf-tools-document"), p, cx)
                    .child(control(LegalDialog::Properties, "pdf-document-properties")),
            );
        let body = if let Some(draft) = self
            .legal
            .dialog
            .as_ref()
            .filter(|draft| draft.doc == doc.id)
        {
            self.legal_draft_form(doc, draft, p, cx)
        } else {
            controls
        }
        .id("pdf-protect-controls");
        PanelList::new("pdf-protect-scroll", body)
            .tracked(&self.legal.scroll)
            .into_any_element()
    }

    fn legal_draft_form(
        &self,
        doc: &pdfcraft_engine::Document,
        draft: &LegalDraft,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let title = match draft.kind {
            LegalDialog::Properties => "pdf-document-properties",
            LegalDialog::HeaderFooter => "pdf-add-header-footer",
            LegalDialog::Watermark => "pdf-add-watermark",
            LegalDialog::Passwords => "pdf-set-passwords",
            LegalDialog::OwnerPassword => "pdf-owner-unlock",
        };
        tools::panel().child(
            tools::section(tr(key(title)), p, cx)
                .when(draft.kind == LegalDialog::Properties, |body| {
                    let mut args = FluentArgs::new();
                    args.set("version", doc.info.pdf_version.as_str());
                    args.set("count", doc.info.pages.len());
                    args.set("bytes", doc.info.file_size);
                    body.child(tr_args("pdf-property-facts", &args)).children(
                        doc.info.custom.iter().map(|(name, value)| {
                            let mut args = FluentArgs::new();
                            args.set("name", name.as_str());
                            args.set("value", value.as_str());
                            div().child(tr_args("pdf-property-entry", &args))
                        }),
                    )
                })
                .children(draft.fields.iter().map(|(label, field)| {
                    let caption = tr(label);
                    tools::field(
                        caption.clone(),
                        div()
                            .id(*label)
                            .test_support()
                            .child(input(field, cx).aria_label(caption)),
                        p,
                        cx,
                    )
                }))
                .child(
                    div()
                        .flex()
                        .gap(metrics::S4)
                        .child(
                            primary_button("pdf-apply-legal", p, cx)
                                .label_text(tr("pdf-apply-legal"), cx)
                                .disabled(
                                    draft.kind == LegalDialog::Properties
                                        && !doc.allows_modification(),
                                )
                                .on_click(cx.listener(|workspace, _, window, cx| {
                                    workspace.apply_legal_draft(window, cx)
                                })),
                        )
                        .child(
                            button("pdf-cancel-legal", p, cx)
                                .label_text(tr("cancel"), cx)
                                .on_click(cx.listener(|workspace, _, window, cx| {
                                    workspace.cancel_legal_draft(window, cx)
                                })),
                        ),
                ),
        )
    }

    fn open_legal_dialog(
        &mut self,
        kind: LegalDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return;
        };
        let mut fields = Vec::new();
        let mut add = |label, value: &str, secret| {
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(value)
                    .masked(secret)
            });
            fields.push((label, field));
        };
        match kind {
            LegalDialog::Properties => {
                for (pdf, label) in [
                    ("Title", key("pdf-property-title")),
                    ("Author", key("pdf-property-author")),
                    ("Subject", key("pdf-property-subject")),
                    ("Keywords", key("pdf-property-keywords")),
                ] {
                    add(label, &doc.info_value(pdf).unwrap_or_default(), false);
                }
            }
            LegalDialog::HeaderFooter => {
                for label in [
                    key("pdf-header-left"),
                    key("pdf-header-center"),
                    key("pdf-header-right"),
                    key("pdf-footer-left"),
                    key("pdf-footer-center"),
                    key("pdf-footer-right"),
                ] {
                    add(label, "", false);
                }
            }
            LegalDialog::Watermark => {
                add(key("pdf-watermark-text"), "", false);
            }
            LegalDialog::Passwords => {
                add(key("pdf-open-password"), "", true);
                add(key("pdf-permissions-password"), "", true);
            }
            LegalDialog::OwnerPassword => {
                add(key("pdf-permissions-password"), "", true);
            }
        }
        let draft = LegalDraft {
            doc: doc.id,
            generation: doc.edit_generation(),
            kind,
            fields,
        };
        self.legal.scroll.set_offset(Point::default());
        if let Some((_, first)) = draft.fields.first() {
            first.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.legal.dialog = Some(draft);
        cx.notify();
    }

    pub(super) fn cancel_legal_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.legal.cancel();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn apply_legal_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use zeroize::Zeroizing;
        let Some(draft) = self.legal.dialog.as_ref() else {
            return;
        };
        let id = draft.doc;
        let Some(doc) = self
            .session
            .get(id)
            .filter(|doc| Some(doc.id) == self.active && doc.edit_generation() == draft.generation)
        else {
            self.status = Some(tr("pdf-properties-changed"));
            cx.notify();
            return;
        };
        let value = |index: usize| draft.fields[index].1.read(cx).value().to_string();
        let pages = || (0..doc.info.pages.len()).collect();
        let page = self.current_page().unwrap_or(0);
        let edit = match draft.kind {
            LegalDialog::Properties => {
                let edits: Vec<_> = METADATA
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (pdf, _))| {
                        let text = value(index);
                        (doc.info_value(pdf).unwrap_or_default() != text).then(|| Edit::SetInfo {
                            key: (*pdf).into(),
                            value: text,
                        })
                    })
                    .collect();
                match edits.len() {
                    0 => {
                        self.cancel_legal_draft(window, cx);
                        return;
                    }
                    1 => edits.into_iter().next().unwrap(),
                    _ => Edit::Batch {
                        label: tr("pdf-document-properties").to_string(),
                        edits,
                    },
                }
            }
            LegalDialog::HeaderFooter => {
                let settings = HeaderFooter {
                    text: std::array::from_fn(value),
                    ..Default::default()
                };
                if settings.text.iter().all(|text| text.trim().is_empty()) {
                    self.status = Some(tr("pdf-header-footer-empty"));
                    cx.notify();
                    return;
                }
                Edit::AddHeaderFooter {
                    pages: pages(),
                    settings,
                    replace: false,
                }
            }
            LegalDialog::Watermark => {
                let text = value(0);
                if text.trim().is_empty() {
                    self.status = Some(tr("pdf-watermark-empty"));
                    cx.notify();
                    return;
                }
                Edit::AddWatermark {
                    pages: pages(),
                    settings: Watermark {
                        text,
                        ..Default::default()
                    },
                    replace: false,
                    file: None,
                }
            }
            LegalDialog::Passwords => {
                let open = Zeroizing::new(value(0));
                let owner = Zeroizing::new(value(1));
                if open.is_empty() && owner.is_empty() {
                    self.status = Some(tr("pdf-enter-password"));
                    cx.notify();
                    return;
                }
                Edit::Protect(Protection {
                    open_password: (!open.is_empty()).then(|| open.to_string()),
                    permissions_password: (!owner.is_empty()).then(|| owner.to_string()),
                    ..Default::default()
                })
            }
            LegalDialog::OwnerPassword => {
                let password = Zeroizing::new(value(0));
                match self.session.unlock(id, &password) {
                    Ok(()) => {
                        self.signing.remember_owner_password(id, password);
                        self.cancel_legal_draft(window, cx);
                    }
                    Err(error) => self.report_legal_error(error, cx),
                }
                return;
            }
        };
        if self.apply_edit(id, edit, page, cx) {
            self.cancel_legal_draft(window, cx);
        }
    }

    fn remove_marks(&mut self, kind: MarkKind, cx: &mut Context<Self>) {
        if let Some(id) = self.active {
            self.apply_edit(
                id,
                Edit::RemoveMarks { kind },
                self.current_page().unwrap_or(0),
                cx,
            );
        }
    }

    fn remove_passwords(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active {
            self.apply_edit(
                id,
                Edit::RemoveProtection,
                self.current_page().unwrap_or(0),
                cx,
            );
        }
    }

    fn audit_redactions(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return;
        };
        match doc.audit_redactions() {
            Ok(findings) => {
                self.legal.audit = Some(AuditResult {
                    doc: doc.id,
                    generation: doc.edit_generation(),
                    findings: findings
                        .into_iter()
                        .map(|finding| (finding.page, finding.kind.id(), finding.covered_text))
                        .collect(),
                });
                self.status = None;
                cx.notify();
            }
            Err(error) => {
                self.legal.audit = None;
                self.report_legal_error(error, cx);
            }
        }
    }

    fn audit_results(
        &self,
        doc: &pdfcraft_engine::Document,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let id = doc.id;
        let Some(audit) = self
            .legal
            .audit
            .as_ref()
            .filter(|audit| audit.doc == id && audit.generation == doc.edit_generation())
        else {
            return div();
        };
        div()
            .flex()
            .flex_col()
            .gap(metrics::S4)
            .when(audit.findings.is_empty(), |body| {
                body.child(tr("pdf-audit-clear"))
            })
            .children(
                audit
                    .findings
                    .iter()
                    .enumerate()
                    .map(|(index, (page, kind, excerpt))| {
                        let page = *page;
                        let label = match *kind {
                            "covered-text" => tr("pdf-audit-covered"),
                            "hidden-under-white" => tr("pdf-audit-white"),
                            _ => tr("pdf-audit-unapplied"),
                        };
                        let mut args = FluentArgs::new();
                        args.set("page", page + 1);
                        args.set("finding", label.as_ref());
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                button(("pdf-audit-finding", index), p, cx)
                                    .label_text(tr_args("pdf-audit-location", &args), cx)
                                    .on_click(cx.listener(move |workspace, _, window, cx| {
                                        workspace.go_to(id, page, window, cx)
                                    })),
                            )
                            .children((!excerpt.is_empty()).then(|| div().child(excerpt.clone())))
                    }),
            )
    }

    fn report_legal_error(&mut self, error: impl std::fmt::Display, cx: &mut Context<Self>) {
        let mut args = FluentArgs::new();
        args.set("error", crate::l10n::engine_message(error));
        self.status = Some(tr_args("edit-error", &args));
        cx.notify();
    }
}
