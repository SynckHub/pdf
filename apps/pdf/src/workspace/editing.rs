use shell::statistics::Commands as _;
use std::{
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use fluent_bundle::FluentArgs;
use gpui_kit::{prelude::*, *};
use pdfcraft_engine::{DocId, Edit, Label};
use shell::{
    palette::Palette,
    session::{End, end},
    statistics,
    widgets::{ButtonLabel as _, banner, button},
};

use publish::{FileIdentity, Publish, file_identity};

use super::{Workspace, diagnostics::Diagnostic, file_name};
use crate::l10n::{tr, tr_args};

actions!(pdf, [Save, SaveAs, Undo, Redo]);

#[derive(Clone, Copy)]
pub(super) enum PageCommand {
    Clockwise,
    Counterclockwise,
    Delete,
    MoveUp,
    MoveDown,
    Blank,
    FromFile,
    Duplicate,
    /// The selected pages, or all of them when no more than one is.
    Reverse,
}

#[derive(Clone, Copy)]
pub(super) enum CloseTarget {
    Tab(DocId),
    Window,
    Restart,
}

#[derive(Clone)]
pub(super) struct SaveConflict {
    pub id: DocId,
    path: PathBuf,
    target: PathBuf,
    actual: Option<FileIdentity>,
}

impl Workspace {
    pub(super) fn update_history_menu(&mut self, cx: &mut Context<Self>) {
        let doc = self.active.and_then(|id| self.session.get(id));
        let undo = history_caption(doc.and_then(|doc| doc.undo_label()), false);
        let redo = history_caption(doc.and_then(|doc| doc.redo_label()), true);
        let captions = (undo, redo);
        if self.history_menu.as_ref() != Some(&captions) {
            self.history_menu = Some(captions.clone());
            cx.defer(move |cx| crate::install_menus(captions.0, captions.1, cx));
        }
    }

    pub(super) fn editing_bindings(root: Div, cx: &Context<Self>) -> Div {
        root.on_command(cx.listener(|workspace, _: &Save, _, cx| {
            if let Some(id) = workspace.active {
                workspace.save(id, None, cx);
            }
        }))
        .on_command(cx.listener(|workspace, _: &SaveAs, window, cx| workspace.save_as(window, cx)))
        .on_command(cx.listener(|workspace, _: &Undo, _, cx| workspace.undo_redo(false, cx)))
        .on_command(cx.listener(|workspace, _: &Redo, _, cx| workspace.undo_redo(true, cx)))
    }

    pub(super) fn current_page(&self) -> Option<usize> {
        self.documents
            .iter()
            .find(|tab| Some(tab.id) == self.active)?
            .reader
            .current()
    }

    pub(super) fn organize(
        &mut self,
        command: PageCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.active else { return };
        let Some(page) = self.current_page() else {
            return;
        };
        let Some(doc) = self.session.get(id) else {
            return;
        };
        let Some(info) = doc.info.pages.get(page) else {
            return;
        };

        let pages: Vec<_> = if self.window_state.ribbon == super::Ribbon::Organize {
            self.organizer
                .pages(doc)
                .map_or_else(|| vec![page], |pages| pages.iter().copied().collect())
        } else {
            vec![page]
        };
        let Some(&first) = pages.first() else {
            return;
        };
        let last = *pages.last().expect("nonempty selection");
        let (edit, target) = match command {
            PageCommand::Clockwise => (Edit::RotatePages { pages, degrees: 90 }, first),
            PageCommand::Counterclockwise => (
                Edit::RotatePages {
                    pages,
                    degrees: -90,
                },
                first,
            ),
            PageCommand::Delete if doc.info.pages.len() > pages.len() => {
                (Edit::DeletePages { pages }, first)
            }
            PageCommand::MoveUp if pages.len() == 1 && first > 0 => (
                Edit::MovePages {
                    pages,
                    to: first - 1,
                },
                first - 1,
            ),
            PageCommand::MoveDown if pages.len() == 1 && last + 1 < doc.info.pages.len() => {
                let to = last + 1;
                (Edit::MovePages { pages, to }, to)
            }
            PageCommand::Blank => (
                Edit::InsertBlankPage {
                    at: last + 1,
                    width: f64::from(info.width),
                    height: f64::from(info.height),
                },
                last + 1,
            ),
            PageCommand::Duplicate => (
                Edit::DuplicatePages {
                    pages,
                    at: Some(last + 1),
                },
                last + 1,
            ),
            PageCommand::Reverse if doc.info.pages.len() > 1 => {
                let pages = if pages.len() > 1 {
                    pages
                } else {
                    (0..doc.info.pages.len()).collect()
                };
                let first = pages[0];
                (Edit::ReversePages { pages }, first)
            }
            PageCommand::FromFile => {
                self.insert_pages_from_file(id, last + 1, window, cx);
                return;
            }
            _ => return,
        };
        let keep = match &edit {
            Edit::RotatePages { pages, .. }
                if self.window_state.ribbon == super::Ribbon::Organize =>
            {
                Some(pages.clone())
            }
            _ => None,
        };
        if self.apply_edit(id, edit, target, cx)
            && let Some(pages) = keep
        {
            let doc = self.session.get(id).expect("edited document");
            self.organizer.keep_pages(doc, pages);
        }
    }

    fn insert_pages_from_file(
        &mut self,
        id: DocId,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("insert-pages-from-file")),
        });
        let generation = self.session.get(id).map(|doc| doc.edit_generation());
        cx.spawn_in(window, async move |workspace, cx| {
            let Ok(Ok(Some(paths))) = response.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let name = file_name(path);
            let path = path.clone();
            let bytes = cx
                .background_executor()
                .spawn(async move { fs::read(path) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                if workspace.session.get(id).map(|doc| doc.edit_generation()) != generation {
                    return;
                }
                match bytes {
                    Ok(bytes) => {
                        workspace.apply_edit(
                            id,
                            Edit::InsertPagesFrom {
                                name,
                                bytes: Arc::new(bytes),
                                pages: None,
                                at,
                                field_conflicts: Default::default(),
                            },
                            at,
                            cx,
                        );
                    }
                    Err(error) => {
                        workspace.report_diagnostic(Diagnostic::named(
                            shell::l10n::key("open-error"),
                            name,
                            error,
                        ));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn apply_edit(
        &mut self,
        id: DocId,
        edit: Edit,
        page: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let result = self.session.apply(id, edit);
        match &result {
            Ok(()) => self.refresh_edited_document(id, page),
            Err(error) => {
                let name = self
                    .documents
                    .get_id(id)
                    .map(|tab| tab.title.to_string())
                    .unwrap_or_default();
                self.report_diagnostic(Diagnostic::edit(name, page, error));
            }
        }
        cx.notify();
        result.is_ok()
    }

    pub(super) fn undo_redo(&mut self, redo: bool, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let Some(doc) = self.session.get(id) else {
            return;
        };
        if (if redo {
            doc.redo_label()
        } else {
            doc.undo_label()
        })
        .is_none()
        {
            return;
        }
        let page = self.current_page().unwrap_or(0);
        let result = if redo {
            self.session.redo(id)
        } else {
            self.session.undo(id)
        };
        match result {
            Ok(label) => {
                self.refresh_edited_document(id, page);
                let mut args = FluentArgs::new();
                args.set("step", label_text(&label).to_string());
                self.status = Some(if redo {
                    tr_args("redid-step", &args)
                } else {
                    tr_args("undid-step", &args)
                });
            }
            Err(error) => {
                let name = self
                    .documents
                    .get_id(id)
                    .map(|tab| tab.title.to_string())
                    .unwrap_or_default();
                self.report_diagnostic(Diagnostic::edit(name, page, &error));
            }
        }
        cx.notify();
    }

    pub(super) fn refresh_edited_document(&mut self, id: DocId, page: usize) {
        if let Some(doc) = self.session.get(id)
            && let Some(tab) = self.documents.iter_mut().find(|tab| tab.id == id)
        {
            tab.reader.reflow(&doc.info.pages, page);
        }
        self.status = None;
    }

    fn save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active {
            self.save_as_document(id, window, cx);
        }
    }

    fn save_as_document(&mut self, id: DocId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.documents.get_id(id) else {
            return;
        };
        let directory = tab.path.parent().unwrap_or(Path::new("."));
        let response = cx.prompt_for_new_path(directory, Some(tab.title.as_ref()));
        cx.spawn_in(window, async move |workspace, cx| {
            let Ok(Ok(Some(mut path))) = response.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("pdf");
            }
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.save(id, Some(path), cx);
            });
        })
        .detach();
    }

    pub(super) fn save(
        &mut self,
        id: DocId,
        destination: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.save_checked(id, destination, None, cx)
    }

    fn save_checked(
        &mut self,
        id: DocId,
        destination: Option<PathBuf>,
        approval: Option<&SaveConflict>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self.documents.iter().position(|tab| tab.id == id) else {
            return false;
        };
        let path = destination.unwrap_or_else(|| self.documents[index].path.clone());
        let mut args = FluentArgs::new();
        args.set("name", file_name(&path));
        let target = atomic_target(&path);
        if target.as_ref().is_ok_and(|target| {
            self.documents.iter().any(|tab| {
                tab.id != id && atomic_target(&tab.path).is_ok_and(|open| open == *target)
            })
        }) {
            self.status = Some(tr_args("save-path-open", &args));
            cx.notify();
            return false;
        }
        self.status = None;
        let started = Instant::now();
        let result = target
            .map_err(Into::into)
            .and_then(|target| self.write_document(index, path, &target, approval));
        match &result {
            Ok(true) => {
                statistics::count_file("save", "pdf", None, started.elapsed());
                self.remove_draft(id);
                if self
                    .save_conflict
                    .as_ref()
                    .is_some_and(|conflict| conflict.id == id)
                {
                    self.save_conflict = None;
                }
            }
            Ok(false) => {}
            Err(error) => {
                let kind = error.downcast_ref::<io::Error>().map(io::Error::kind);
                statistics::count_error("save", kind.unwrap_or(io::ErrorKind::Other));
                args.set("error", crate::l10n::engine_message(error));
                self.status = Some(tr_args("save-error", &args));
            }
        }
        cx.notify();
        matches!(result, Ok(true))
    }

    fn write_document(
        &mut self,
        index: usize,
        path: PathBuf,
        target: &Path,
        approval: Option<&SaveConflict>,
    ) -> gpui_kit::Result<bool> {
        let tab = &self.documents[index];
        let id = tab.id;
        let doc = self.session.get(id).expect("tab has an engine document");
        let same_path =
            tab.path == path || atomic_target(&tab.path).is_ok_and(|open| open == target);
        if same_path && tab.rebase_pending == Some(doc.edit_generation()) {
            self.rebase_saved(index)?;
            return Ok(true);
        }
        if same_path && !doc.dirty {
            return Ok(true);
        }
        let expected = if let Some(approval) = approval {
            if approval.target != target {
                self.save_conflict = Some(SaveConflict {
                    id,
                    path,
                    target: target.to_owned(),
                    actual: file_identity(target)?,
                });
                return Ok(false);
            }
            approval.actual
        } else if same_path {
            tab.disk
        } else {
            file_identity(target)?
        };
        let bytes = if doc.dirty {
            let bytes = self.session.save_bytes(id)?;
            self.session.check_save(id, &bytes)?;
            bytes
        } else {
            tab.file_bytes.clone()
        };
        let dirty = doc.dirty;
        let needs_rebase = dirty || bytes == doc.saved_bytes();
        let generation = doc.edit_generation();
        let directory = self.publish_directory()?;
        match publish::Publisher::new(&directory)
            .write(target, expected.as_ref(), |file| file.write_all(&bytes))?
        {
            Publish::Changed { actual, draft } => {
                let durable = if dirty {
                    self.checkpoint_refused_save(id, &bytes)
                } else {
                    Ok(())
                };
                if let Err(error) = durable.and_then(|()| draft.retire()) {
                    self.note_publish_error(target, error);
                }
                self.save_conflict = Some(SaveConflict {
                    id,
                    path,
                    target: target.to_owned(),
                    actual,
                });
                Ok(false)
            }
            Publish::Written {
                identity,
                conflict,
                cleanup_error,
            } => {
                if let Some(copy) = conflict {
                    self.note_publish_conflict(target, &copy);
                }
                if let Some(error) = cleanup_error {
                    self.note_publish_error(target, error);
                }
                let tab = &mut self.documents[index];
                if let Some(saved) = self
                    .window_state
                    .restore_order
                    .iter_mut()
                    .find(|saved| **saved == tab.path)
                {
                    saved.clone_from(&path);
                }
                tab.title = file_name(&path).into();
                tab.path = path;
                tab.file_bytes = bytes;
                tab.disk = Some(identity);
                if needs_rebase {
                    tab.rebase_pending = Some(generation);
                    self.rebase_saved(index)?;
                }
                Ok(true)
            }
        }
    }

    fn rebase_saved(&mut self, index: usize) -> gpui_kit::Result<()> {
        let tab = &mut self.documents[index];
        let result = self.session.mark_saved(
            tab.id,
            tab.file_bytes.clone(),
            Some(tab.path.to_string_lossy().into_owned()),
        );
        tab.rebase_pending = result
            .as_ref()
            .err()
            .and_then(|_| self.session.get(tab.id).map(|doc| doc.edit_generation()));
        result.map_err(Into::into)
    }

    pub(super) fn publish_directory(&self) -> io::Result<PathBuf> {
        #[cfg(test)]
        let directory = self
            .window_state
            .directory
            .as_deref()
            .or(Some(self.test_profile.path()));
        #[cfg(not(test))]
        let directory = self.window_state.directory.as_deref();
        #[cfg(all(target_os = "macos", feature = "layout-capture"))]
        let capture = std::env::var_os("PDF_CAPTURE_OUT").map(PathBuf::from);
        #[cfg(all(target_os = "macos", feature = "layout-capture"))]
        let directory = directory.or(capture.as_deref());
        directory
            .map(|path| path.join("publishing"))
            .ok_or_else(|| io::Error::other(tr("missing-data-directory").to_string()))
    }

    pub(super) fn write_output(&mut self, target: &Path, bytes: &[u8]) -> io::Result<()> {
        let output = publish_output(&self.publish_directory()?, target, bytes)?;
        self.finish_output(target, output);
        Ok(())
    }

    pub(super) fn finish_output(&mut self, target: &Path, output: Publish) {
        if let Publish::Written {
            conflict,
            cleanup_error,
            ..
        } = output
        {
            if let Some(copy) = conflict {
                self.note_publish_conflict(target, &copy);
            }
            if let Some(error) = cleanup_error {
                self.note_publish_error(target, error);
            }
        }
    }

    pub(super) fn note_publish_conflict(&mut self, target: &Path, copy: &Path) {
        let mut args = FluentArgs::new();
        args.set("path", target.display().to_string());
        args.set("copy", copy.display().to_string());
        self.window_state
            .publish_notices
            .push(tr_args("save-conflicted-copy", &args));
    }

    pub(super) fn note_publish_error(&mut self, target: &Path, error: std::io::Error) {
        let mut args = FluentArgs::new();
        args.set("path", target.display().to_string());
        args.set("error", error.to_string());
        self.window_state
            .publish_notices
            .push(tr_args("save-cleanup-pending", &args));
    }

    pub(super) fn save_conflict_bar(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let conflict = self.save_conflict.clone()?;
        let id = conflict.id;
        let mut args = FluentArgs::new();
        args.set("path", conflict.path.display().to_string());
        Some(
            banner(p)
                .child(tr_args("save-conflict-detail", &args))
                .child(
                    button("save-conflict-as", p, cx)
                        .label_text(tr("save-pdf-as"), cx)
                        .on_click(cx.listener(move |workspace, _, window, cx| {
                            workspace.save_as_document(id, window, cx);
                        })),
                )
                .child(
                    button("save-conflict-overwrite", p, cx)
                        .label_text(tr("save-overwrite"), cx)
                        .on_click(cx.listener(move |workspace, _, _, cx| {
                            workspace.save_checked(
                                id,
                                Some(conflict.path.clone()),
                                Some(&conflict),
                                cx,
                            );
                        })),
                )
                .child(
                    button("save-conflict-cancel", p, cx)
                        .label_text(tr("cancel"), cx)
                        .on_click(cx.listener(|workspace, _, _, cx| {
                            workspace.save_conflict = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn attach_window_close(window: &Window, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.request_close(CloseTarget::Window, window, cx);
            });
            false
        });
    }

    pub(crate) fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_close(CloseTarget::Window, window, cx);
    }

    /// Whether the system can end the app now. If not, asks about what is not
    /// saved, and then quits.
    #[cfg(target_os = "macos")]
    pub(crate) fn may_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.closing && self.unsaved_for(CloseTarget::Window).is_empty() {
            self.discard_drafts();
            end(self, End::Quit, cx);
            return true;
        }
        window.activate_window();
        cx.defer_in(window, Self::quit);
        false
    }

    fn unsaved_for(&self, target: CloseTarget) -> Vec<DocId> {
        self.documents
            .iter()
            .filter(|tab| match target {
                CloseTarget::Tab(id) => tab.id == id,
                CloseTarget::Window | CloseTarget::Restart => true,
            })
            .filter(|tab| self.session.get(tab.id).is_some_and(|doc| doc.dirty))
            .map(|tab| tab.id)
            .collect()
    }

    pub(super) fn request_close(
        &mut self,
        target: CloseTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closing {
            return;
        }
        let dirty = self.unsaved_for(target);
        if dirty.is_empty() {
            self.finish_close(target, window, cx);
            return;
        }
        self.closing = true;
        let detail = tr("close-unsaved-detail");
        let save = if dirty.len() > 1 {
            tr("save-all-pdfs")
        } else {
            tr("save-pdf")
        };
        let response = window.prompt(
            PromptLevel::Warning,
            &tr("close-unsaved-title"),
            Some(&detail),
            &[
                PromptButton::ok(save),
                PromptButton::new(tr("discard-pdf-changes")),
                PromptButton::cancel(tr("cancel")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |workspace, cx| {
            let answer = response.await.ok();
            let _ = workspace.update_in(cx, |workspace, window, cx| {
                workspace.closing = false;
                let close = match answer {
                    Some(0) => {
                        let notices = workspace.window_state.publish_notices.len();
                        dirty.into_iter().all(|id| workspace.save(id, None, cx))
                            && (matches!(target, CloseTarget::Tab(_))
                                || workspace.window_state.publish_notices.len() == notices)
                    }
                    Some(1) => true,
                    _ => false,
                };
                if close {
                    workspace.finish_close(target, window, cx);
                }
            });
        })
        .detach();
    }

    fn finish_close(&mut self, target: CloseTarget, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            CloseTarget::Tab(id) => self.close(id, cx),
            CloseTarget::Window => {
                self.discard_drafts();
                end(self, End::Quit, cx);
                window.remove_window();
            }
            CloseTarget::Restart if shell::updates::ready(cx) => {
                self.discard_drafts();
                end(self, End::Restart, cx);
                // Deferred: installing ends the app, and this window is in use.
                cx.defer(shell::updates::install);
            }
            CloseTarget::Restart => {
                let Some(update) = self
                    .window_state
                    .update
                    .take()
                    .filter(shell::restart::Update::still_installed)
                else {
                    self.status = Some(tr("reader-update-unavailable"));
                    cx.notify();
                    return;
                };
                self.discard_drafts();
                end(self, End::Restart, cx);
                #[cfg(target_os = "macos")]
                match shell::restart::relaunch(&update.path) {
                    Ok(()) => cx.quit(),
                    Err(error) => {
                        self.window_state.checkpoints.go_on();
                        self.report_path_error(&update.path, error);
                        self.window_state.update = Some(update);
                    }
                }
                #[cfg(target_os = "windows")]
                {
                    cx.set_restart_path(update.path);
                    cx.restart();
                }
            }
        }
    }
}

// Replace the file a symlink points at, keeping the symlink itself.
pub(super) fn publish_output(directory: &Path, target: &Path, bytes: &[u8]) -> io::Result<Publish> {
    let output =
        publish::Publisher::new(directory).replace(target, |file| file.write_all(bytes))?;
    if matches!(output, Publish::Changed { .. }) {
        // The journal retains the output for restart.
        return Err(io::Error::other(tr("save-output-changed").to_string()));
    }
    Ok(output)
}

pub(super) fn atomic_target(path: &Path) -> std::io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(target) => Ok(target),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::path::absolute(path),
        Err(error) => Err(error),
    }
}

pub(super) fn history_caption(label: Option<&Label>, redo: bool) -> SharedString {
    let Some(label) = label else {
        return if redo { tr("redo-pdf") } else { tr("undo-pdf") };
    };
    let mut args = FluentArgs::new();
    args.set("step", label_text(label).to_string());
    if redo {
        tr_args("redo-step", &args)
    } else {
        tr_args("undo-step", &args)
    }
}

/// The step to undo that takes back a request to the assistant.
pub(super) const ASSISTANT_CHANGES: &str = "Assistant’s changes";

fn label_text(label: &Label) -> SharedString {
    match label.wording {
        ASSISTANT_CHANGES => tr("agent-changes"),
        "Recognize text" => tr("pdf-make-searchable"),
        "{batch}" if label.value.as_deref() == Some(pdfcraft_engine::find_replace::REPLACE_ALL) => {
            tr("replace-all-text")
        }
        "{batch}" => label
            .value
            .clone()
            .map(SharedString::from)
            .unwrap_or_else(|| tr("pdf-change")),
        "Rotate page" => tr("rotate-page"),
        "Rotate pages" => tr("rotate-pages"),
        "Delete page" => tr("delete-page"),
        "Delete pages" => tr("delete-pages"),
        "Move page" => tr("move-page"),
        "Move pages" => tr("move-pages"),
        "Insert blank page" => tr("insert-blank-page"),
        "Fill in {name}" => {
            let mut args = FluentArgs::new();
            args.set("name", label.value.as_deref().unwrap_or_default());
            tr_args("filled-field", &args)
        }
        "Clear form" => tr("clear-pdf-form"),
        "Set tab order" => tr("pdf-tab-order"),
        "Edit text" => tr("pdf-select-text"),
        "Add text" => tr("pdf-add-text"),
        "Move image" => tr("move-page-image"),
        "Replace image" => tr("replace-page-image"),
        "Delete image" => tr("delete-page-image"),
        "Add redaction mark" => tr("pdf-mark-redaction"),
        "Apply redactions" => tr("pdf-apply-redactions"),
        "Add header & footer" => tr("pdf-add-header-footer"),
        "Remove header & footer" => tr("pdf-remove-header-footer"),
        "Add watermark" => tr("pdf-add-watermark"),
        "Remove watermark" => tr("pdf-remove-watermarks"),
        "Protect with password" => tr("pdf-set-passwords"),
        "Remove security" => tr("pdf-remove-passwords"),
        "Change Title" => tr("pdf-property-change-title"),
        "Change Author" => tr("pdf-property-change-author"),
        "Change Subject" => tr("pdf-property-change-subject"),
        "Change Keywords" => tr("pdf-property-change-keywords"),
        "Add signature" => tr("pdf-place-signature"),
        "Add sticky note" => tr("add-pdf-note"),
        "Add highlight" => tr("add-pdf-highlight"),
        "Add underline" => tr("comment-underline-text"),
        "Add strikethrough" => tr("comment-strike-text"),
        "Add rectangle" => tr("draw-rectangle"),
        "Add oval" => tr("draw-oval"),
        "Add arrow" => tr("draw-arrow"),
        "Add drawing" => tr("draw-ink"),
        "Add text box" => tr("add-text-box"),
        "Add stamp" => tr("stamp-tool"),
        "Reply" => tr("reply-comment"),
        "Edit comment" => tr("edit-comment"),
        "Move comment" => tr("move-comment"),
        "Resize comment" => tr("resize-comment"),
        "Change comment properties" => tr("change-comment-properties"),
        "Delete comment" => tr("delete-comment"),
        "Set status Completed" | "Set status None" => tr("change-comment-status"),
        "Insert pages from {name}" => {
            let mut args = FluentArgs::new();
            args.set("name", label.value.as_deref().unwrap_or_default());
            tr_args("inserted-pages-from-file", &args)
        }
        _ => tr("pdf-change"),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};
    use pdfcraft_engine::{Edit, Session};

    use super::Workspace;

    #[gpui_kit::test]
    fn save_as_checks_the_resolved_destination(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("Original.pdf");
        let alias = directory.path().join("Original link.pdf");
        let other = directory.path().join("Other.pdf");
        let other_alias = directory.path().join("Other link.pdf");
        let engine = Session::new();
        let initial = engine.create_blank(612., 792., 1).unwrap();
        let replacement = engine.create_blank(300., 500., 1).unwrap();
        fs::write(&original, &*initial).unwrap();
        fs::write(&other, &*replacement).unwrap();
        symlink(&original, &alias).unwrap();
        symlink(&other, &other_alias).unwrap();

        let opened = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::settings::initialize(directory.path(), cx);
            cx.open_window(WindowOptions::default(), move |window, cx| {
                cx.new(|cx| {
                    let mut workspace = Workspace::new(window, cx);
                    workspace.open_path(other.clone(), cx);
                    workspace.open_path(original.clone(), cx);
                    let id = workspace.active.unwrap();
                    assert!(workspace.apply_edit(
                        id,
                        Edit::RotatePages {
                            pages: vec![0],
                            degrees: 90,
                        },
                        0,
                        cx,
                    ));
                    assert!(!workspace.save(id, Some(other_alias.clone()), cx));
                    assert_eq!(fs::read(&other).unwrap(), *replacement);

                    fs::write(&original, &*replacement).unwrap();
                    assert!(!workspace.save(id, Some(alias.clone()), cx));
                    assert_eq!(fs::read(&original).unwrap(), *replacement);
                    assert!(workspace.session.get(id).unwrap().dirty);

                    let stale = workspace.save_conflict.clone().unwrap();
                    fs::write(&original, &*initial).unwrap();
                    assert!(!workspace.save_checked(id, Some(alias.clone()), Some(&stale), cx));
                    assert_eq!(fs::read(&original).unwrap(), *initial);
                    let approval = workspace.save_conflict.clone().unwrap();
                    assert!(workspace.save_checked(id, Some(alias.clone()), Some(&approval), cx));
                    let saved = fs::read(&original).unwrap();
                    assert!(saved.starts_with(&initial) && saved.len() > initial.len());
                    assert!(fs::symlink_metadata(&alias).unwrap().is_symlink());
                    assert!(!workspace.session.get(id).unwrap().dirty);
                    workspace
                })
            })
        });
        cx.foreground_executor().block_test(opened).unwrap();
    }
}
