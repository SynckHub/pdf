use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use fluent_bundle::FluentArgs;
use gpui_kit::{component::input::InputState, prelude::*, *};
use pdfcraft_engine::{OpenContext, PreparedDocument};
use pdfcraft_render::{OpenError, looks_like_pdf};
use publish::{FileIdentity, read_version};
use shell::{
    l10n::key,
    metrics,
    palette::Palette,
    statistics,
    widgets::{ButtonLabel as _, banner, button, input},
};
use zeroize::Zeroizing;

use super::{Document, Workspace, diagnostics::Diagnostic, file_name};
use crate::{
    l10n::{tr, tr_args},
    reader::Reader,
};

#[derive(Default)]
pub(super) struct Opening {
    pending: VecDeque<PathBuf>,
    task: Option<Task<()>>,
    locked: VecDeque<(PathBuf, Arc<Vec<u8>>, FileIdentity)>,
    password: Option<Entity<InputState>>,
    unlocking: bool,
}

impl Opening {
    pub(super) fn is_at_work(&self) -> bool {
        self.task.is_some()
    }
}

enum Prepared {
    Folder,
    Locked(Arc<Vec<u8>>, FileIdentity),
    Pdf(Box<PreparedDocument>, Arc<Vec<u8>>, FileIdentity),
}

fn prepare(context: OpenContext, path: &Path) -> Result<Prepared, Diagnostic> {
    if path.is_dir() {
        return Ok(Prepared::Folder);
    }
    let (bytes, identity) = super::editing::atomic_target(path)
        .and_then(|target| read_version(&target))
        .map_err(|error| Diagnostic::named(key("open-error"), file_name(path), error))?;
    if !looks_like_pdf(&bytes) {
        return Err(Diagnostic::named(key("not-a-pdf"), file_name(path), ""));
    }
    let bytes = Arc::new(bytes);
    match prepare_pdf(context, path, bytes.clone(), identity, None) {
        Ok(prepared) => Ok(prepared),
        Err(OpenError::NeedsPassword | OpenError::WrongPassword) => {
            Ok(Prepared::Locked(bytes, identity))
        }
        Err(error) => Err(open_diagnostic(path, error)),
    }
}

fn open_diagnostic(path: &Path, error: OpenError) -> Diagnostic {
    let key = match error {
        OpenError::Invalid(_) => key("damaged-pdf"),
        OpenError::Unsupported(_) => key("unsupported-pdf"),
        _ => key("open-error"),
    };
    Diagnostic::named(key, file_name(path), error)
}

fn prepare_pdf(
    context: OpenContext,
    path: &Path,
    bytes: Arc<Vec<u8>>,
    identity: FileIdentity,
    password: Option<&str>,
) -> Result<Prepared, OpenError> {
    context
        .prepare_open(
            file_name(path),
            Some(path.to_string_lossy().into_owned()),
            bytes.clone(),
            password,
        )
        .map(|document| Prepared::Pdf(Box::new(document), bytes, identity))
}

impl Workspace {
    pub(crate) fn queue_open(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.opening.pending.extend(paths);
        self.drain_opens(cx);
    }

    fn drain_opens(&mut self, cx: &mut Context<Self>) {
        if self.opening.task.is_some() || self.opening.pending.is_empty() {
            return;
        }
        let executor = cx.background_executor().clone();
        self.opening.task = Some(cx.spawn(async move |entity, cx| {
            loop {
                let next = entity.update(cx, |workspace, cx| {
                    while let Some(path) = workspace.opening.pending.pop_front() {
                        let path = match std::path::absolute(&path) {
                            Ok(path) => path,
                            Err(error) => {
                                workspace.report_path_error(&path, error);
                                cx.notify();
                                continue;
                            }
                        };
                        if let Some(tab) = workspace.documents.iter().find(|doc| doc.path == path) {
                            let id = tab.id;
                            workspace.leave_new_tab();
                            workspace.activate_document(id, cx);
                            continue;
                        }
                        return Some((path, workspace.session.open_context()));
                    }
                    workspace.opening.task = None;
                    cx.notify();
                    None
                });
                let Ok(Some((path, context))) = next else {
                    break;
                };
                let path_on_worker = path.clone();
                let started = Instant::now();
                let result = executor
                    .spawn(async move { prepare(context, &path_on_worker) })
                    .await;
                match &result {
                    Ok(Prepared::Pdf(_, bytes, _)) => {
                        let bytes = bytes.len() as u64;
                        statistics::count_file("open", "pdf", Some(bytes), started.elapsed());
                    }
                    Ok(Prepared::Locked(..)) => statistics::count(&["open", "pdf", "locked"]),
                    Ok(Prepared::Folder) => {}
                    Err(diagnostic) => statistics::count(&["failed", "open", diagnostic.key]),
                }
                if entity
                    .update(cx, |workspace, cx| {
                        workspace.install_open(path, result, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn install_open(
        &mut self,
        path: PathBuf,
        result: Result<Prepared, Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.documents.iter().find(|doc| doc.path == path) {
            self.activate_document(tab.id, cx);
            return;
        }
        match result {
            Ok(Prepared::Folder) => self.open_folder(path, cx),
            Ok(Prepared::Locked(bytes, identity)) => {
                let mut args = FluentArgs::new();
                args.set("name", file_name(&path));
                if self.window_state.restore_order.contains(&path) {
                    args.set("path", path.display().to_string());
                    self.window_state
                        .failed_opens
                        .insert(path.clone(), tr_args("restore-file-locked", &args));
                } else {
                    self.status = Some(tr_args("encrypted-pdf", &args));
                }
                if !self
                    .opening
                    .locked
                    .iter()
                    .any(|(locked, _, _)| locked == &path)
                {
                    self.opening.locked.push_back((path, bytes, identity));
                }
            }
            Ok(Prepared::Pdf(prepared, file_bytes, identity)) => {
                self.install_pdf(path, *prepared, file_bytes, identity, cx);
            }
            Err(diagnostic) => {
                if self.window_state.restore_order.contains(&path) {
                    let mut args = FluentArgs::new();
                    args.set("path", path.display().to_string());
                    args.set("error", diagnostic.summary().to_string());
                    self.window_state
                        .failed_opens
                        .insert(path, tr_args("restore-file-error", &args));
                } else {
                    self.report_diagnostic(diagnostic);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn install_pdf(
        &mut self,
        path: PathBuf,
        prepared: PreparedDocument,
        file_bytes: Arc<Vec<u8>>,
        identity: FileIdentity,
        cx: &mut Context<Self>,
    ) {
        let id = self.session.commit_open(prepared);
        let doc = self.session.get(id).expect("just opened");
        let mut reader = Reader::new(&doc.info.pages);
        if let Some(&view) = self.window_state.positions.get(&path) {
            reader.restore_view(view, &doc.info.pages);
        }
        let index = self.restore_index(&path);
        self.window_state.failed_opens.remove(&path);
        self.documents.insert(
            index,
            Document {
                id,
                title: file_name(&path).into(),
                path: path.clone(),
                reader,
                file_bytes,
                disk: Some(identity),
                rebase_pending: None,
            },
        );
        self.status = None;
        self.leave_new_tab();
        self.activate_document(id, cx);
        self.note_recent(path, false, cx);
    }

    pub(super) fn retry_restore(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self
            .opening
            .locked
            .iter()
            .position(|(locked, _, _)| locked == path)
        {
            if self.opening.password.is_none() {
                self.opening.locked.rotate_left(index);
                self.prompt_locked_password(window, cx);
            }
        } else {
            self.queue_open([path.to_owned()], cx);
        }
    }

    pub(super) fn forget_restore(&mut self, path: &Path) {
        self.resolve_restore(path);
        self.window_state
            .restore_order
            .retain(|entry| entry != path);
    }

    pub(super) fn resolve_restore(&mut self, path: &Path) {
        self.window_state.failed_opens.remove(path);
        if self
            .opening
            .locked
            .front()
            .is_some_and(|(locked, _, _)| locked == path)
        {
            self.opening.password = None;
            self.opening.unlocking = false;
        }
        self.opening.locked.retain(|(locked, _, _)| locked != path);
    }

    pub(super) fn locked_pdf_button(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        (!self.opening.locked.is_empty() && self.opening.password.is_none()).then(|| {
            button("pdf-open-locked", p, cx)
                .h(metrics::control_mini())
                .label_text(tr("pdf-open-locked"), cx)
                .on_click(cx.listener(|workspace, _, window, cx| {
                    workspace.prompt_locked_password(window, cx)
                }))
                .into_any_element()
        })
    }

    pub(super) fn prompt_locked_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.opening.locked.is_empty() || self.opening.password.is_some() {
            return;
        }
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        password.read(cx).focus_handle(cx).focus(window, cx);
        self.opening.password = Some(password);
        cx.notify();
    }

    pub(super) fn password_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.opening
            .password
            .as_ref()
            .is_some_and(|field| field.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    pub(super) fn open_password_bar(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let field = self.opening.password.as_ref()?;
        let (path, _, _) = self.opening.locked.front()?;
        let mut args = FluentArgs::new();
        args.set("name", file_name(path));
        Some(
            banner(p)
                .child(tr_args("pdf-open-password-for", &args))
                .child(
                    div().id("locked-pdf-password").test_support().child(
                        input(field, cx)
                            .w(metrics::FORM_LABEL)
                            .aria_label(tr("pdf-open-password")),
                    ),
                )
                .child(
                    button("submit-locked-pdf", p, cx)
                        .label_text(tr("pdf-open-locked"), cx)
                        .on_click(cx.listener(|workspace, _, window, cx| {
                            workspace.submit_locked_password(window, cx)
                        })),
                )
                .child(
                    button("cancel-locked-pdf", p, cx)
                        .label_text(tr("cancel"), cx)
                        .on_click(cx.listener(|workspace, _, window, cx| {
                            workspace.opening.locked.pop_front();
                            workspace.opening.password = None;
                            workspace.opening.unlocking = false;
                            workspace.status = None;
                            window.focus(&workspace.focus, cx);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    #[cfg(test)]
    pub(super) fn unlock_test_pdf(
        &mut self,
        path: &Path,
        password: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.retry_restore(path, window, cx);
        self.opening
            .password
            .as_ref()
            .unwrap()
            .update(cx, |field, cx| {
                field.set_value(password, window, cx);
            });
        self.submit_locked_password(window, cx);
    }

    fn submit_locked_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, bytes, identity)) = self.opening.locked.front().cloned() else {
            return;
        };
        let Some(field) = self.opening.password.clone() else {
            return;
        };
        if self.opening.unlocking {
            return;
        }
        let password = Zeroizing::new(field.read(cx).value().to_string());
        self.opening.unlocking = true;
        let context = self.session.open_context();
        let source = path.clone();
        cx.spawn_in(window, async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { prepare_pdf(context, &source, bytes, identity, Some(&password)) },
                )
                .await;
            let _ = workspace.update_in(cx, |workspace, window, cx| {
                if workspace.opening.password.as_ref() != Some(&field) {
                    return;
                }
                workspace.opening.unlocking = false;
                match result {
                    Ok(prepared) => {
                        workspace.opening.locked.pop_front();
                        workspace.opening.password = None;
                        workspace.install_open(path, Ok(prepared), cx);
                        window.focus(&workspace.focus, cx);
                    }
                    Err(OpenError::NeedsPassword | OpenError::WrongPassword) => {
                        field.update(cx, |field, cx| field.set_value("", window, cx));
                        field.read(cx).focus_handle(cx).focus(window, cx);
                        workspace.status = Some(tr("pdf-incorrect-password"));
                    }
                    Err(error) => {
                        workspace.report_diagnostic(open_diagnostic(&path, error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The recovery transaction and the capture fixture need the document
    /// registered before they can attach their own state to its tab.
    pub(crate) fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match std::path::absolute(&path) {
            Ok(path) => {
                if let Some(tab) = self.documents.iter().find(|doc| doc.path == path) {
                    self.activate_document(tab.id, cx);
                } else {
                    let prepared = prepare(self.session.open_context(), &path);
                    self.install_open(path, prepared, cx);
                }
            }
            Err(error) => {
                self.report_path_error(&path, error);
                cx.notify();
            }
        }
    }
}
