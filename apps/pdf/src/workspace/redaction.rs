use std::path::Path;

use fluent_bundle::FluentArgs;
use gpui_kit::{prelude::*, *};
use pdfcraft_engine::{DocId, Document, Shape};
use shell::{
    palette::Palette,
    panels::tools,
    widgets::{ButtonLabel as _, primary_button},
};

use super::{Workspace, editing::atomic_target, file_name};
use crate::{
    l10n::{tr, tr_args},
    tool::Tool,
};

pub(super) struct Report {
    id: DocId,
    generation: u64,
    marks: usize,
    unsearched: bool,
}

impl Workspace {
    pub(super) fn redaction_controls(&self, doc: &Document, p: Palette, cx: &Context<Self>) -> Div {
        let marks = doc.redaction_marks();
        let mut args = FluentArgs::new();
        args.set("count", marks);
        tools::section(tr("pdf-tools-redactions"), p, cx)
            .when(doc.allows_annotation(), |body| {
                body.child(
                    tools::action("pdf-mark-redaction", tr("pdf-mark-redaction"), p, cx)
                        .tooltip(tr("pdf-mark-redaction"))
                        .on_click(cx.listener(|workspace, event, window, cx| {
                            workspace.choose_redaction(
                                shell::interaction::locks_tool(event),
                                window,
                                cx,
                            )
                        })),
                )
                .when(
                    self.documents
                        .get_id(doc.id)
                        .is_some_and(|tab| tab.reader.text_selection().is_some()),
                    |body| {
                        body.child(
                            tools::action(
                                "pdf-mark-selected-text",
                                tr("pdf-mark-selected-text"),
                                p,
                                cx,
                            )
                            .on_click(cx.listener(
                                |workspace, _, _, cx| {
                                    workspace.redact_selected_text(cx);
                                },
                            )),
                        )
                    },
                )
            })
            .when(marks != 0, |body| {
                body.child(tr_args("pdf-redaction-pending", &args)).when(
                    doc.allows_modification(),
                    |body| {
                        body.child(
                            primary_button("pdf-apply-redactions", p, cx)
                                .label_text(tr("pdf-apply-redactions"), cx)
                                .on_click(cx.listener(|workspace, _, window, cx| {
                                    workspace.confirm_redactions(window, cx)
                                })),
                        )
                    },
                )
            })
            .when_some(
                self.redaction_report.as_ref().filter(|report| {
                    report.id == doc.id && report.generation == doc.edit_generation()
                }),
                |body, report| {
                    args.set("count", report.marks);
                    body.child(tr_args("pdf-redaction-applied", &args))
                        .when(report.unsearched, |body| {
                            body.child(tr("pdf-redaction-unsearched"))
                        })
                },
            )
    }

    pub(super) fn choose_redaction(
        &mut self,
        lock: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.active else { return };
        let selected = self
            .documents
            .get_id(id)
            .and_then(|tab| tab.reader.selection());
        if !lock
            && selected.is_some_and(|region| {
                region.start[0] != region.end[0] && region.start[1] != region.end[1]
            })
        {
            self.mark_redaction(cx);
        } else {
            self.arm_tool(Tool::Redact, lock, window, cx);
            self.status = Some(tr("pdf-redaction-drag"));
            cx.notify();
        }
    }

    pub(super) fn mark_redaction(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self
            .documents
            .iter()
            .find(|tab| Some(tab.id) == self.active)
        else {
            return;
        };
        let selected = tab.reader.selection().and_then(|selection| {
            let page = self.session.get(tab.id)?.info.pages.get(selection.page)?;
            let rect = selection.rect(page);
            (rect[0] < rect[2] && rect[1] < rect[3])
                .then(|| (selection.page, page.view_rect_to_quad(rect)))
        });
        let Some((page, quad)) = selected else {
            self.status = Some(tr("pdf-redaction-drag"));
            cx.notify();
            return;
        };
        let shape = Shape::Redact {
            quads: vec![quad],
            overlay: String::new(),
            look: Default::default(),
        };
        if self.annotate(tab.id, page, shape, String::new(), cx) {
            self.status = None;
            cx.notify();
        }
    }

    fn confirm_redactions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return;
        };
        if doc.redaction_marks() == 0 {
            return;
        }
        let (id, generation) = (doc.id, doc.edit_generation());
        let Some(tab) = self.documents.get_id(id) else {
            return;
        };
        let directory = tab.path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let mut args = FluentArgs::new();
        args.set(
            "name",
            tab.path.file_stem().unwrap_or_default().to_string_lossy(),
        );
        let name = tr_args("pdf-redacted-filename", &args);
        let response = window.prompt(
            PromptLevel::Warning,
            &tr("pdf-redaction-confirm-title"),
            Some(&tr("pdf-redaction-confirm-detail")),
            &[
                PromptButton::ok(tr("pdf-apply-redactions")),
                PromptButton::cancel(tr("cancel")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |workspace, cx| {
            if response.await.ok() != Some(0) {
                return;
            }
            let Ok(response) = workspace.update(cx, |_, cx| {
                cx.prompt_for_new_path(&directory, Some(name.as_ref()))
            }) else {
                return;
            };
            let Ok(Ok(Some(mut path))) = response.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("pdf");
            }
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.save_redacted_copy(id, generation, &path, cx);
            });
        })
        .detach();
    }

    pub(super) fn save_redacted_copy(
        &mut self,
        id: DocId,
        generation: u64,
        path: &Path,
        cx: &mut Context<Self>,
    ) {
        let result = (|| -> gpui_kit::Result<()> {
            if self.active != Some(id)
                || self
                    .session
                    .get(id)
                    .is_none_or(|doc| doc.edit_generation() != generation)
            {
                return Err(
                    std::io::Error::other(tr("pdf-redaction-target-changed").to_string()).into(),
                );
            }
            let target = atomic_target(path)?;
            if self
                .documents
                .iter()
                .any(|tab| atomic_target(&tab.path).is_ok_and(|open| open == target))
            {
                return Err(
                    std::io::Error::other(tr("pdf-redaction-copy-path").to_string()).into(),
                );
            }
            let copy = self.session.redacted_copy(
                id,
                file_name(&target),
                Some(target.to_string_lossy().into_owned()),
            )?;
            let expected = publish::file_identity(&target)?;
            let directory = self.publish_directory()?;
            let identity = match publish::Publisher::new(&directory).write(
                &target,
                expected.as_ref(),
                |file| std::io::Write::write_all(file, &copy.bytes),
            )? {
                publish::Publish::Changed { .. } => {
                    return Err(std::io::Error::other(
                        tr("pdf-redaction-target-changed").to_string(),
                    )
                    .into());
                }
                publish::Publish::Written {
                    identity,
                    conflict,
                    cleanup_error,
                } => {
                    if let Some(conflict) = conflict {
                        self.note_publish_conflict(&target, &conflict);
                    }
                    if let Some(error) = cleanup_error {
                        self.note_publish_error(&target, error);
                    }
                    identity
                }
            };
            self.install_pdf(target, copy.document, copy.bytes, identity, cx);
            let doc = self
                .active
                .and_then(|id| self.session.get(id))
                .expect("installed redacted copy");
            self.redaction_report = Some(Report {
                id: doc.id,
                generation: doc.edit_generation(),
                marks: copy.marks,
                unsearched: copy.unsearched,
            });
            self.set_tool(Tool::Select);
            Ok(())
        })();
        self.status = Some(match result {
            Ok(()) => tr("pdf-redaction-copy-saved"),
            Err(error) => {
                let mut args = FluentArgs::new();
                args.set("error", crate::l10n::engine_message(error));
                tr_args("pdf-redaction-copy-error", &args)
            }
        });
        cx.notify();
    }
}
