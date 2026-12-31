use std::io;

use pdfcraft_engine::optimize;
use zeroize::Zeroizing;

use super::{diagnostics::Diagnostic, editing::atomic_target, *};

pub(super) mod export;
pub(super) mod pages;
mod view;

#[cfg(test)]
pub(super) mod tests;

use super::tools::OpenFiles;
use export::Export;
use pages::{Crop, Replace, Resize};

actions!(
    pdf,
    [
        CropPages,
        ReduceFileSize,
        ReplacePages,
        ResizePages,
        SavePdfA
    ]
);

pub(super) struct Dialogs {
    dialog: Option<Dialog>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    busy: Option<SharedString>,
    error: Option<Diagnostic>,
}

enum Dialog {
    Crop(Crop),
    Resize(Resize),
    Replace(Replace),
    Export {
        kind: Export,
        source: PathBuf,
        result: Option<export::PreparedCopy>,
        filing: bool,
    },
}

impl Dialogs {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            dialog: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            busy: None,
            error: None,
        }
    }

    pub(super) fn open(&self) -> bool {
        self.dialog.is_some()
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn ready_for_capture(&self) -> bool {
        self.busy.is_none()
    }
}

impl Workspace {
    pub(super) fn dialog_bindings(root: Div, cx: &Context<Self>) -> Div {
        root.on_command(
            cx.listener(|workspace, _: &CropPages, window, cx| workspace.start_crop(window, cx)),
        )
        .on_command(cx.listener(|workspace, _: &ResizePages, window, cx| {
            workspace.start_resize(window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &ReplacePages, window, cx| {
            workspace.start_replace_pages(window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &ReduceFileSize, window, cx| {
            workspace.start_export(Export::Reduce, window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &SavePdfA, window, cx| {
            workspace.start_export(Export::PdfA, window, cx);
        }))
    }

    fn show_dialog(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        self.dialogs.dialog = Some(dialog);
        self.dialogs.scroll = ScrollHandle::new();
        self.dialogs.busy = None;
        self.dialogs.error = None;
        self.dialogs.focus.focus(window, cx);
        cx.notify();
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.busy.is_none() {
            self.dialogs.dialog = None;
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    /// The files of open tabs as they are now, with what is not saved yet.
    pub(super) fn open_files(&self) -> Result<OpenFiles, pdfcraft_engine::EditError> {
        self.documents
            .iter()
            .filter_map(|tab| Some((tab, self.session.get(tab.id)?)))
            .map(|(tab, doc)| {
                let bytes = self.session.save_bytes(doc.id)?;
                let password = doc.password.clone().map(Zeroizing::new);
                Ok((tab.path.clone(), (bytes, password)))
            })
            .collect()
    }

    fn start_export(&mut self, kind: Export, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.open() || self.window_state.settings.is_some() || !self.can_export(&kind) {
            return;
        }
        let Some(id) = self.active else { return };
        let Some(doc) = self.session.get(id) else {
            return;
        };
        let Some(tab) = self.documents.get_id(id) else {
            return;
        };
        let source = tab.path.clone();
        let password = doc.password.clone().map(Zeroizing::new);
        let pages = doc.info.pages.len();
        let snapshot = match kind {
            Export::PdfA => self.session.save_full_bytes(id),
            Export::Reduce if doc.dirty => self.session.save_bytes(id),
            Export::Reduce => Ok(doc.saved_bytes()),
        };
        let job = match kind {
            Export::Reduce => self
                .session
                .optimize_job(id, &optimize::Settings::default(), &[])
                .map(Some),
            Export::PdfA => Ok(None),
        };
        self.show_dialog(
            Dialog::Export {
                kind,
                source,
                result: None,
                filing: false,
            },
            window,
            cx,
        );
        let (snapshot, job) = match snapshot.and_then(|snapshot| Ok((snapshot, job?))) {
            Ok(pair) => pair,
            Err(error) => {
                self.dialog_error(error, cx);
                return;
            }
        };
        self.dialogs.busy = Some(tr("pdf-copy-preparing"));
        cx.spawn_in(window, async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match job {
                        Some(job) => export::reduce(job, snapshot.len(), password, pages),
                        None => export::archival(snapshot, password, pages),
                    }
                })
                .await;
            let _ = workspace.update_in(cx, |workspace, _, cx| {
                workspace.dialogs.busy = None;
                match result {
                    Ok(output) => {
                        if let Some(Dialog::Export { result, .. }) = &mut workspace.dialogs.dialog {
                            *result = Some(output);
                        }
                    }
                    Err(error) => workspace.dialog_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn can_export(&self, kind: &Export) -> bool {
        self.active
            .and_then(|id| self.session.get(id))
            .is_some_and(|doc| {
                !doc.is_signed()
                    && !doc.info.pages.is_empty()
                    && match kind {
                        Export::Reduce => doc.allows_modification(),
                        Export::PdfA => doc.allows_security_change(),
                    }
            })
    }

    pub(super) fn can_reduce_file_size(&self) -> bool {
        self.can_export(&Export::Reduce)
    }

    pub(super) fn can_save_pdfa(&self) -> bool {
        self.can_export(&Export::PdfA)
    }

    fn save_export(&mut self, bytes: Arc<Vec<u8>>, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.busy.is_some() {
            return;
        }
        let Some(dialog) = &self.dialogs.dialog else {
            return;
        };
        let (name, sources) = match dialog {
            Dialog::Crop(_) | Dialog::Resize(_) | Dialog::Replace(_) => return,
            Dialog::Export {
                kind,
                source,
                result,
                filing,
            } => {
                if !result
                    .as_ref()
                    .is_some_and(|output| output.can_save(*filing))
                {
                    return;
                }
                (kind.file_name(), vec![source.clone()])
            }
        };
        let directory = sources
            .first()
            .and_then(|path| path.parent())
            .unwrap_or(Path::new("."));
        let response = ask_new_path(directory, Some(tr(name).as_ref()), cx);
        self.dialogs.busy = Some(tr("pdf-copy-choosing-destination"));
        self.dialogs.error = None;
        cx.notify();
        cx.spawn_in(window, async move |workspace, cx| {
            let result = response.await;
            let _ = workspace.update_in(cx, |workspace, window, cx| {
                workspace.dialogs.busy = None;
                workspace.dialogs.focus.focus(window, cx);
                match result {
                    Ok(Some(path)) => match named_pdf(path) {
                        Ok(path) => workspace.write_export(path, &sources, &bytes, window, cx),
                        Err(error) => workspace.dialog_error(error, cx),
                    },
                    Err(error) => workspace.dialog_error(error, cx),
                    _ => cx.notify(),
                }
            });
        })
        .detach();
    }

    fn write_export(
        &mut self,
        path: PathBuf,
        sources: &[PathBuf],
        bytes: &[u8],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let write_error =
            |error| Diagnostic::named(key("pdf-copy-write-error"), file_name(&path), error);
        let result = (|| {
            let target = atomic_target(&path).map_err(write_error)?;
            if sources
                .iter()
                .map(PathBuf::as_path)
                .chain(self.documents.iter().map(|tab| tab.path.as_path()))
                .any(|source| atomic_target(source).is_ok_and(|source| source == target))
            {
                return Err(Diagnostic::new(
                    key("pdf-copy-source-conflict"),
                    FluentArgs::new(),
                    "",
                ));
            }
            Ok(target)
        })()
        .and_then(|target| self.write_output(&target, bytes).map_err(write_error));
        if let Err(diagnostic) = result {
            self.dialogs.error = Some(diagnostic);
            cx.notify();
            return;
        }
        self.close_dialog(window, cx);
        let mut args = FluentArgs::new();
        args.set("name", file_name(&path));
        self.status = Some(tr_args("pdf-copy-saved", &args));
        cx.notify();
    }

    /// Says what to write in the dialog instead.
    fn dialog_hint(&mut self, label: &'static str, cx: &mut Context<Self>) {
        self.dialogs.error = Some(Diagnostic::new(label, FluentArgs::new(), ""));
        cx.notify();
    }

    fn dialog_error(&mut self, error: impl std::fmt::Display, cx: &mut Context<Self>) {
        self.dialogs.error = Some(Diagnostic::new(
            key("pdf-copy-error"),
            FluentArgs::new(),
            error,
        ));
        cx.notify();
    }
}

/// Asks for one PDF or image. The driver of the hidden window has its own answer.
fn ask_file(label: &str, cx: &App) -> Task<gpui_kit::Result<Option<PathBuf>>> {
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    if let Some(files) = std::env::var_os("PDF_CAPTURE_FILES") {
        return Task::ready(Ok(std::env::split_paths(&files).next()));
    }
    let response = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(tr(label)),
    });
    cx.spawn(async move |_| Ok(response.await??.and_then(|paths| paths.into_iter().next())))
}

/// Asks where to save a new file. The driver of the hidden window answers
/// with its own folder, so no panel of the system opens.
pub(super) fn ask_new_path(
    directory: &Path,
    name: Option<&str>,
    cx: &App,
) -> Task<gpui_kit::Result<Option<PathBuf>>> {
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    if let Some(directory) = std::env::var_os("PDF_CAPTURE_OUT") {
        return Task::ready(Ok(name.map(|name| Path::new(&directory).join(name))));
    }
    let response = cx.prompt_for_new_path(directory, name);
    cx.spawn(async move |_| response.await?)
}

/// The path with `.pdf` when it was typed without. The system asked about
/// replacing the name as it was typed, so the longer one must be free.
pub(super) fn named_pdf(mut path: PathBuf) -> io::Result<PathBuf> {
    if path.extension().is_none() {
        path.set_extension("pdf");
        if path.exists() {
            let mut args = FluentArgs::new();
            args.set("name", file_name(&path));
            return Err(io::Error::other(
                tr_args("pdf-name-taken", &args).to_string(),
            ));
        }
    }
    Ok(path)
}

#[cfg(all(target_os = "macos", feature = "layout-capture"))]
impl Workspace {
    pub(super) fn stage_dialog_capture(
        &mut self,
        scene: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match scene {
            "court-reduce" => {
                self.start_export(Export::Reduce, window, cx);
                true
            }
            "court-pdfa" => {
                self.start_export(Export::PdfA, window, cx);
                true
            }
            _ => false,
        }
    }
}
