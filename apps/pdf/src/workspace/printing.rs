use std::{io, sync::Arc};

use gpui_kit::{Context, Window};
use pdfcraft_engine::{DocId, Session, print};
use shell::printing::{self, PrintJob, Printable};

use super::Workspace;
use crate::l10n::{tr, tr_args};

#[derive(Debug)]
struct PdfPrint {
    bytes: Arc<Vec<u8>>,
    sizes: Vec<(f32, f32)>,
}

impl PdfPrint {
    fn prepare(session: &Session, id: DocId) -> io::Result<Self> {
        let document = session
            .get(id)
            .ok_or_else(|| io::Error::other(shell::l10n::tr("print-native-error").to_string()))?;
        if !document.allows_printing() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr("pdf-print-forbidden").to_string(),
            ));
        }
        let pages = &document.info.pages;
        let first = pages
            .first()
            .ok_or_else(|| io::Error::other(shell::l10n::tr("print-native-error").to_string()))?;
        let paper = (
            f64::from(first.width.min(first.height)),
            f64::from(first.width.max(first.height)),
        );
        let settings = print::Settings {
            pages: (0..pages.len()).collect(),
            paper,
            layout: print::Layout::Size(print::SizeMode::Shrink),
            ..Default::default()
        };
        // The engine prepares a new, unlocked print copy from the working
        // document and flattens restricted jobs to at most 150 dpi.
        let bytes = session.print_pdf(id, &settings).map_err(io::Error::other)?;
        let bytes = Arc::new(bytes);
        let sizes = pdfcraft_render::inspect(bytes.clone(), None)
            .map_err(io::Error::other)?
            .pages
            .into_iter()
            .map(|page| (page.width, page.height))
            .collect();
        Ok(Self { bytes, sizes })
    }
}

impl Printable for PdfPrint {
    fn pdf_bytes(&self) -> io::Result<&[u8]> {
        Ok(&self.bytes)
    }

    fn page_size(&self, page: usize) -> (f32, f32) {
        self.sizes[page]
    }

    fn page_count(&self) -> usize {
        self.sizes.len()
    }
}

impl Workspace {
    pub(super) fn print(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self
            .documents
            .iter()
            .find(|doc| Some(doc.id) == self.active)
        else {
            return;
        };
        if self
            .session
            .get(tab.id)
            .is_none_or(|doc| doc.info.pages.is_empty())
        {
            return;
        }
        let document = match PdfPrint::prepare(&self.session, tab.id) {
            Ok(document) => document,
            Err(error) => {
                self.print_error(error, cx);
                return;
            }
        };
        let job = PrintJob {
            title: tab.title.clone(),
            document,
        };
        match begin_print(job, window, cx) {
            Ok(task) => cx
                .spawn(async move |entity, cx| {
                    if let Err(error) = task.await {
                        let _ = entity.update(cx, |workspace, cx| workspace.print_error(error, cx));
                    }
                })
                .detach(),
            Err(error) => self.print_error(error, cx),
        }
    }

    fn print_error(&mut self, error: impl std::fmt::Display, cx: &mut Context<Self>) {
        let mut args = fluent_bundle::FluentArgs::new();
        args.set("error", error.to_string());
        self.status = Some(tr_args("print-job-error", &args));
        cx.notify();
    }
}

fn begin_print(
    job: PrintJob<PdfPrint>,
    window: &mut Window,
    cx: &gpui_kit::App,
) -> printing::Submission {
    #[cfg(test)]
    if let Some(sink) = cx.try_global::<tests::PrintSink>() {
        return (sink.0)(job);
    }
    printing::print(job, window, cx)
}

#[cfg(test)]
mod tests;
