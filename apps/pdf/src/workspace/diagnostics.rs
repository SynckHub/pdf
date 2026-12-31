use std::fmt::Display;

use fluent_bundle::FluentArgs;
use gpui_kit::*;
use pdfcraft_engine::EditError;
use shell::{
    l10n::key,
    metrics,
    palette::Palette,
    widgets::{ButtonLabel as _, button},
};

use super::Workspace;
use crate::l10n::{tr, tr_args};

#[derive(Debug)]
pub(super) struct Diagnostic {
    pub(super) key: &'static str,
    pub(super) args: FluentArgs<'static>,
    detail: String,
}

impl Diagnostic {
    pub(super) fn new(key: &'static str, args: FluentArgs<'static>, detail: impl Display) -> Self {
        Self {
            key,
            args,
            detail: crate::l10n::engine_message(detail),
        }
    }

    pub(super) fn named(key: &'static str, name: String, detail: impl Display) -> Self {
        let mut args = FluentArgs::new();
        args.set("name", name);
        Self::new(key, args, detail)
    }

    pub(super) fn edit(name: String, page: usize, error: &EditError) -> Self {
        let (key, name) = match error {
            EditError::NotPermitted(_) => (key("pdf-edit-protected"), name),
            EditError::Create(pdfcraft_create::CreateError::Image(image, _)) => {
                (key("pdf-edit-image-unreadable"), image.clone())
            }
            _ => (key("pdf-edit-failed"), name),
        };
        let mut diagnostic = Self::named(key, name, error);
        diagnostic.args.set("page", page + 1);
        diagnostic
    }

    pub(super) fn summary(&self) -> SharedString {
        tr_args(self.key, &self.args)
    }

    pub(super) fn details_button(
        &self,
        id: impl Into<ElementId>,
        p: Palette,
        cx: &Context<Workspace>,
    ) -> Option<AnyElement> {
        if self.detail.is_empty() {
            return None;
        }
        let summary = self.summary();
        let detail = self.detail.clone();
        Some(
            button(id, p, cx)
                .h(metrics::control_mini())
                .label_text(tr("pdf-diagnostic-details"), cx)
                .on_click(move |_, window, cx| {
                    let _answer = window.prompt(
                        PromptLevel::Warning,
                        &summary,
                        Some(&detail),
                        &[PromptButton::cancel(tr("pdf-diagnostic-close"))],
                        cx,
                    );
                })
                .into_any_element(),
        )
    }

    #[cfg(test)]
    pub(super) fn detail(&self) -> &str {
        &self.detail
    }
}

impl Workspace {
    pub(super) fn report_diagnostic(&mut self, diagnostic: Diagnostic) {
        let summary = diagnostic.summary();
        self.status = Some(summary.clone());
        self.diagnostic = Some((summary, diagnostic));
    }

    pub(super) fn status_diagnostic(&self) -> Option<&Diagnostic> {
        let (summary, diagnostic) = self.diagnostic.as_ref()?;
        // Ordinary status updates still own the status bar and replace its
        // details along with the text.
        (self.status.as_ref() == Some(summary)).then_some(diagnostic)
    }
}
