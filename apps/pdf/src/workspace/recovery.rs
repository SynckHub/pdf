use std::{
    collections::HashMap,
    io::{self, Read, Write},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui_kit::{base::FocusTrapElement as _, component::input::InputState};
use pdfcraft_render::OpenError;
use publish::{FileIdentity, StagedWrite, read_version};
use serde::{Deserialize, Serialize};
use shell::{
    recovery::{self, DraftRow, RecoveryPrompt, RecoveryWorkspace, hash},
    widgets::input,
};
use zeroize::Zeroizing;

use super::*;

const CHECKPOINT_DELAY: Duration = Duration::from_millis(250);
const MAGIC: &[u8; 8] = b"PDFDRAFT";

#[derive(Serialize, Deserialize)]
struct Record {
    path: PathBuf,
    time: u64,
    disk: Option<FileIdentity>,
    view: Option<crate::reader::SavedView>,
    size: u64,
    digest: String,
}

struct Checkpoint {
    id: DocId,
    generation: u64,
    destination: PathBuf,
    record: Record,
    bytes: Arc<Vec<u8>>,
}

impl Record {
    fn new(
        path: PathBuf,
        disk: Option<FileIdentity>,
        view: Option<crate::reader::SavedView>,
        size: usize,
    ) -> Self {
        Self {
            path,
            disk,
            view,
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            size: size as u64,
            digest: String::new(),
        }
    }

    fn stage(&mut self, destination: &Path, bytes: &[u8]) -> io::Result<StagedWrite> {
        self.digest = hash(bytes);
        let header = serde_json::to_vec(self)?;
        StagedWrite::stage(destination, |file| {
            file.write_all(MAGIC)?;
            file.write_all(&(header.len() as u32).to_le_bytes())?;
            file.write_all(&header)?;
            file.write_all(bytes)
        })
    }

    fn read(path: &Path) -> io::Result<(Self, fs::File)> {
        let mut file = fs::File::open(path)?;
        let mut magic = [0; 8];
        let mut length = [0; 4];
        file.read_exact(&mut magic)?;
        file.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length);
        if &magic != MAGIC || length > 1024 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut header = vec![0; length as usize];
        file.read_exact(&mut header)?;
        let record: Self = serde_json::from_slice(&header)?;
        if file.metadata()?.len().checked_sub(12 + u64::from(length)) != Some(record.size) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok((record, file))
    }

    fn body(path: &Path) -> io::Result<Vec<u8>> {
        let (record, mut file) = Self::read(path)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        if bytes.len() as u64 != record.size || hash(&bytes) != record.digest {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(bytes)
    }
}

pub(super) struct Recovery {
    written: HashMap<DocId, (u64, PathBuf)>,
    pending: Vec<(PathBuf, Record)>,
    visible: bool,
    password: Option<(usize, Entity<InputState>)>,
    task: Option<Task<()>>,
    overlay_focus: FocusHandle,
    first: FocusHandle,
    scroll: ScrollHandle,
}

impl Recovery {
    pub fn new(cx: &App) -> Self {
        Self {
            written: HashMap::new(),
            pending: Vec::new(),
            visible: false,
            password: None,
            task: None,
            overlay_focus: cx.focus_handle(),
            first: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
        }
    }
}

fn draft_path(directory: &Path) -> io::Result<PathBuf> {
    let token = getrandom::u64().map_err(|error| io::Error::other(error.to_string()))?;
    Ok(directory.join(format!("{token:016x}.draft")))
}

impl Workspace {
    pub(super) fn restore_publishes(&mut self, profile: &Path) {
        let directory = profile.join("recovery");
        let mut conflicts = Vec::new();
        let mut errors = Vec::new();
        publish::Publisher::recover(
            &profile.join("publishing"),
            |journal, path, disk, bytes| {
                let name = journal.file_stem().ok_or(io::ErrorKind::InvalidData)?;
                let record = directory.join(name).with_extension("draft");
                let view = self.window_state.positions.get(path).copied();
                Record::new(path.to_owned(), disk, view, bytes.len())
                    .stage(&record, &bytes)?
                    .commit()
            },
            |path, copy| conflicts.push((path.to_owned(), copy.to_owned())),
            |path, error| errors.push((path.to_owned(), error)),
        );
        publish::Publisher::recover(
            &directory,
            |journal, path, _, bytes| {
                if path.parent() != Some(directory.as_path())
                    || path.extension().is_none_or(|ext| ext != "draft")
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let name = journal.file_stem().ok_or(io::ErrorKind::InvalidData)?;
                let record = directory.join(name).with_extension("draft");
                publish::Publisher::default()
                    .replace(&record, |file| file.write_all(&bytes))?
                    .checked()
            },
            |path, copy| conflicts.push((path.to_owned(), copy.to_owned())),
            |path, error| errors.push((path.to_owned(), error)),
        );
        for (path, copy) in conflicts {
            self.note_publish_conflict(&path, &copy);
        }
        for (path, error) in errors {
            self.note_recovery_error(&path, error);
        }
    }

    fn note_recovery_error(&mut self, path: &Path, error: io::Error) {
        let mut args = FluentArgs::new();
        args.set("path", path.display().to_string());
        args.set("error", error.to_string());
        self.window_state
            .publish_notices
            .push(tr_args("recovery-record-error", &args));
    }

    pub(crate) fn restore_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = &self.window_state.directory else {
            return;
        };
        let directory = profile.join("recovery");
        let mut errors = Vec::new();
        match fs::read_dir(&directory) {
            Ok(entries) => {
                for entry in entries {
                    let path = match entry {
                        Ok(entry) => entry.path(),
                        Err(error) => {
                            errors.push((directory.clone(), error));
                            continue;
                        }
                    };
                    if path.extension().is_none_or(|ext| ext != "draft") {
                        continue;
                    }
                    match Record::read(&path) {
                        Ok((record, _)) => self.recovery.pending.push((path, record)),
                        Err(error) => errors.push((path, error)),
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => errors.push((directory, error)),
        }
        for (path, error) in errors {
            self.note_recovery_error(&path, error);
        }
        self.recovery
            .pending
            .sort_by_key(|(_, record)| std::cmp::Reverse(record.time));
        if !self.recovery.pending.is_empty() {
            self.recovery.visible = true;
            self.recovery.first.focus(window, cx);
        }
        cx.observe_self(|workspace, cx| {
            if workspace.recovery.task.is_none() {
                workspace.recovery.task = Some(cx.spawn(async move |entity, cx| {
                    let executor = cx.background_executor().clone();
                    loop {
                        executor.timer(CHECKPOINT_DELAY).await;
                        let Ok(checkpoints) =
                            entity.update(cx, |workspace, _| workspace.checkpoints())
                        else {
                            return;
                        };
                        if checkpoints.is_empty() {
                            break;
                        }
                        // Run the writes in order. A newer edit can occur while
                        // its predecessor reaches disk. Keep that predecessor
                        // until a newer complete checkpoint replaces it.
                        for mut checkpoint in checkpoints {
                            let stage = executor
                                .spawn(async move {
                                    let stage = checkpoint
                                        .record
                                        .stage(&checkpoint.destination, &checkpoint.bytes);
                                    (checkpoint, stage)
                                })
                                .await;
                            let Ok(ok) = entity.update(cx, |workspace, cx| {
                                workspace.install_checkpoint(stage, cx)
                            }) else {
                                return;
                            };
                            if !ok {
                                let _ = entity
                                    .update(cx, |workspace, _| workspace.recovery.task = None);
                                return;
                            }
                        }
                    }
                    let _ = entity.update(cx, |workspace, _| workspace.recovery.task = None);
                }));
            }
        })
        .detach();
    }

    fn checkpoints(&mut self) -> Vec<Checkpoint> {
        let Some(directory) = self
            .window_state
            .directory
            .as_ref()
            .map(|directory| directory.join("recovery"))
        else {
            return Vec::new();
        };
        let clean: Vec<_> = self
            .recovery
            .written
            .keys()
            .copied()
            .filter(|id| self.session.get(*id).is_none_or(|doc| !doc.dirty))
            .collect();
        for id in clean {
            self.remove_draft(id);
        }
        self.documents
            .iter()
            .filter_map(|tab| {
                let document = self.session.get(tab.id)?;
                let generation = document.edit_generation();
                let written = self.recovery.written.get(&tab.id);
                if !document.dirty || written.is_some_and(|(written, _)| *written == generation) {
                    return None;
                }
                let snapshot = self.session.recovery_snapshot(tab.id)?;
                let destination = written
                    .map(|(_, path)| path.clone())
                    .or_else(|| draft_path(&directory).ok())?;
                Some(Checkpoint {
                    id: tab.id,
                    generation,
                    destination,
                    record: Record::new(
                        tab.path.clone(),
                        tab.disk,
                        tab.reader.saved_view(),
                        snapshot.bytes.len(),
                    ),
                    bytes: snapshot.bytes,
                })
            })
            .collect()
    }

    pub(super) fn checkpoint_refused_save(&mut self, id: DocId, bytes: &[u8]) -> io::Result<()> {
        let tab = self.documents.get_id(id).expect("refused save has a tab");
        let doc = self.session.get(id).expect("refused save has a document");
        let profile = self.publish_directory()?;
        let directory = profile.with_file_name("recovery");
        let destination = self
            .recovery
            .written
            .get(&id)
            .map(|(_, path)| path.clone())
            .map_or_else(|| draft_path(&directory), Ok)?;
        let mut record = Record::new(
            tab.path.clone(),
            tab.disk,
            tab.reader.saved_view(),
            bytes.len(),
        );
        record.stage(&destination, bytes)?.commit()?;
        self.recovery
            .written
            .insert(id, (doc.edit_generation(), destination));
        Ok(())
    }

    fn install_checkpoint(
        &mut self,
        (checkpoint, staged): (Checkpoint, io::Result<StagedWrite>),
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .recovery
            .written
            .get(&checkpoint.id)
            .is_some_and(|(generation, _)| *generation >= checkpoint.generation)
        {
            return true;
        }
        let still_dirty = self
            .session
            .get(checkpoint.id)
            .is_some_and(|document| document.dirty);
        if !still_dirty
            || self.documents.get_id(checkpoint.id).is_none_or(|tab| {
                tab.path != checkpoint.record.path || tab.disk != checkpoint.record.disk
            })
        {
            return true;
        }
        match staged.and_then(|stage| stage.commit()) {
            Ok(()) => {
                self.recovery.written.insert(
                    checkpoint.id,
                    (checkpoint.generation, checkpoint.destination),
                );
                true
            }
            Err(error) => {
                let previous = self.status.clone();
                self.report_path_error(&checkpoint.destination, error);
                if previous != self.status {
                    cx.notify();
                }
                false
            }
        }
    }

    #[cfg(test)]
    fn checkpoint_drafts(&mut self, cx: &mut Context<Self>) {
        for mut checkpoint in self.checkpoints() {
            let stage = checkpoint
                .record
                .stage(&checkpoint.destination, &checkpoint.bytes);
            assert!(self.install_checkpoint((checkpoint, stage), cx));
        }
    }

    pub(super) fn discard_drafts(&mut self) {
        let ids: Vec<_> = self.recovery.written.keys().copied().collect();
        for id in ids {
            self.remove_draft(id);
        }
    }

    pub(super) fn remove_draft(&mut self, id: DocId) {
        if let Some((_, path)) = self.recovery.written.remove(&id)
            && let Err(error) = recovery::remove(&path)
        {
            self.report_path_error(&path, error);
        }
    }

    pub(super) fn recovery_overlay(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        if self.recovery.visible
            && let Some((index, field)) = self.recovery.password.as_ref()
            && let Some((_, record)) = self.recovery.pending.get(*index)
        {
            let mut args = FluentArgs::new();
            args.set("name", file_name(&record.path));
            return Some(
                shell::picker::modal(
                    "recovery-password-dialog",
                    tr_args("pdf-recovery-password-for", &args),
                )
                .absolute()
                .inset(Pixels::ZERO)
                .flex()
                .items_center()
                .justify_center()
                .bg(black().opacity(0.35))
                .occlude()
                .capture_key_down(cx.listener(|workspace, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        workspace.cancel_recovery_password(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div()
                        .w(metrics::DIALOG_S)
                        .p(metrics::DIALOG_PAD)
                        .rounded(metrics::RADIUS_CARD)
                        .bg(p.paper)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap(metrics::S8)
                        .child(tr_args("pdf-recovery-password-for", &args))
                        .child(input(field, cx).aria_label(tr("pdf-open-password")))
                        .children(self.status.clone())
                        .child(
                            div()
                                .flex()
                                .gap(metrics::S4)
                                .child(
                                    button("submit-recovery-password", p, cx)
                                        .label_text(tr("restore-draft"), cx)
                                        .on_click(cx.listener(|workspace, _, window, cx| {
                                            workspace.submit_recovery_password(window, cx)
                                        })),
                                )
                                .child(
                                    button("cancel-recovery-password", p, cx)
                                        .label_text(tr("cancel"), cx)
                                        .on_click(cx.listener(|workspace, _, window, cx| {
                                            workspace.cancel_recovery_password(window, cx)
                                        })),
                                ),
                        ),
                )
                .focus_trap("recovery-password-focus", &self.recovery.overlay_focus)
                .into_any_element(),
            );
        }
        self.recovery.visible.then(|| {
            RecoveryPrompt {
                drafts: self
                    .recovery
                    .pending
                    .iter()
                    .map(|(_, record)| DraftRow {
                        title: shell::workspace::path_name(&record.path),
                        file: None,
                        kept: Duration::from_millis(record.time),
                    })
                    .collect(),
                first: &self.recovery.first,
                overlay: &self.recovery.overlay_focus,
                scroll: &self.recovery.scroll,
            }
            .render(p, cx)
            .into_any_element()
        })
    }

    fn restore_draft(
        &mut self,
        index: usize,
        password: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Result<()> {
        let (record_path, record) = &self.recovery.pending[index];
        let path = record.path.clone();
        if self
            .documents
            .iter()
            .any(|tab| tab.path == path && self.session.get(tab.id).is_some_and(|doc| doc.dirty))
        {
            return Err(std::io::Error::other(tr("recovery-already-edited").to_string()).into());
        }
        let recovered = Arc::new(Record::body(record_path)?);
        let original =
            super::editing::atomic_target(&path).and_then(|target| read_version(&target));
        let unchanged = match &original {
            Ok((_, disk)) => Some(disk) == record.disk.as_ref(),
            Err(error) => record.disk.is_none() && error.kind() == io::ErrorKind::NotFound,
        };
        let destination = if unchanged {
            path.clone()
        } else {
            let mut args = FluentArgs::new();
            args.set(
                "name",
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            );
            args.set(
                "id",
                file_name(record_path).trim_end_matches(".draft").to_owned(),
            );
            path.with_file_name(tr_args("recovery-copy-name", &args).as_ref())
        };
        let name = file_name(&destination);
        let display_path = destination.to_string_lossy().into_owned();
        let id = self
            .session
            .open(&name, Some(display_path.clone()), recovered, password)?;
        self.session.mark_recovered(id, Some(display_path));
        let doc = self.session.get(id).expect("opened the draft");
        let mut reader = Reader::new(&doc.info.pages);
        if let Some(view) = record
            .view
            .or_else(|| self.window_state.positions.get(&path).copied())
        {
            reader.restore_view(view, &doc.info.pages);
        }
        let draft = Document {
            id,
            path: destination.clone(),
            title: name.into(),
            reader,
            file_bytes: Arc::new(
                original
                    .ok()
                    .filter(|_| unchanged)
                    .map(|(bytes, _)| bytes)
                    .unwrap_or_default(),
            ),
            disk: record.disk.filter(|_| unchanged),
            rebase_pending: None,
        };
        let generation = doc.edit_generation();
        let record_path = record_path.clone();
        if unchanged {
            let index =
                if let Some(existing) = self.documents.iter().position(|doc| doc.path == path) {
                    let old = self.documents[existing].id;
                    self.close(old, cx);
                    existing
                } else {
                    self.restore_index(&path)
                };
            self.resolve_restore(&path);
            self.documents.insert(index, draft);
        } else {
            let mut args = FluentArgs::new();
            args.set("path", path.display().to_string());
            args.set("copy", destination.display().to_string());
            self.window_state
                .publish_notices
                .push(tr_args("recovery-copy-notice", &args));
            self.documents.push(draft);
        }
        self.recovery.written.insert(id, (generation, record_path));
        self.activate_document(id, cx);
        Ok(())
    }

    fn cancel_recovery_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recovery.password = None;
        self.recovery.first.focus(window, cx);
        cx.notify();
    }

    fn submit_recovery_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((index, field)) = self.recovery.password.clone() else {
            return;
        };
        let password = Zeroizing::new(field.read(cx).value().to_string());
        match self.restore_draft(index, Some(&password), cx) {
            Ok(()) => self.finish_draft(index, window, cx),
            Err(error) if needs_password(error.as_ref()) => {
                field.update(cx, |field, cx| field.set_value("", window, cx));
                field.read(cx).focus_handle(cx).focus(window, cx);
                self.status = Some(tr("pdf-incorrect-password"));
            }
            Err(error) => self.report_path_error(Path::new("recovery"), error),
        }
        cx.notify();
    }

    fn finish_draft(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.recovery.password = None;
        self.recovery.pending.remove(index);
        if self.recovery.pending.is_empty() {
            self.dismiss_overlay(window, cx);
        } else {
            self.recovery.first.focus(window, cx);
        }
    }
}

fn needs_password(error: &(dyn std::error::Error + 'static)) -> bool {
    matches!(
        error.downcast_ref::<OpenError>(),
        Some(OpenError::NeedsPassword | OpenError::WrongPassword)
    )
}

impl RecoveryWorkspace for Workspace {
    fn dismiss_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recovery.visible = false;
        self.recovery.password = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn drafts(&self) -> usize {
        self.recovery.pending.len()
    }

    fn resolve_draft(
        &mut self,
        index: usize,
        restore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One that wants a password is answered before the others go on.
        if self.recovery.password.is_some() {
            return;
        }
        let Some((record, _)) = self.recovery.pending.get(index) else {
            return;
        };
        let result = if restore {
            self.restore_draft(index, None, cx)
        } else {
            recovery::remove(record).map_err(Into::into)
        };
        match result {
            Ok(()) => self.finish_draft(index, window, cx),
            Err(error) if needs_password(error.as_ref()) => {
                let field = cx.new(|cx| InputState::new(window, cx).masked(true));
                field.read(cx).focus_handle(cx).focus(window, cx);
                self.recovery.password = Some((index, field));
                self.status = None;
            }
            Err(error) => self.report_path_error(Path::new("recovery"), error),
        }
        cx.notify();
    }
}

#[cfg(test)]
mod crash_tests;

#[cfg(test)]
mod tests {
    use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};
    use pdfcraft_engine::{Edit, Protection};

    use super::{Recovery, RecoveryWorkspace as _, Session, Workspace, fs};

    #[gpui_kit::test]
    fn restores_edits_without_overwriting_a_changed_original(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("data");
        let original = directory.path().join("Original.pdf");
        let copy = directory.path().join("Recovered.pdf");
        let engine = Session::new();
        let initial = engine.create_blank(612., 792., 1).unwrap();
        let replacement = engine.create_blank(300., 500., 1).unwrap();
        fs::write(&original, initial.as_slice()).unwrap();

        let opened = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::settings::initialize(&data, cx);
            gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                cx.new(|cx| {
                    let mut workspace = Workspace::new(window, cx);
                    workspace.window_state.directory = Some(data.clone());
                    workspace.open_path(original.clone(), cx);
                    let id = workspace.active.unwrap();
                    assert!(workspace.apply_edit(
                        id,
                        Edit::InsertBlankPage {
                            at: 1,
                            width: 350.,
                            height: 600.,
                        },
                        1,
                        cx,
                    ));
                    workspace.checkpoint_drafts(cx);
                    assert_eq!(fs::read(&original).unwrap(), *initial);

                    // A fresh process knows the record from disk only.
                    workspace.recovery = Recovery::new(cx);
                    workspace.close(id, cx);
                    fs::write(&original, replacement.as_slice()).unwrap();
                    workspace.open_path(original.clone(), cx);
                    let original_id = workspace.active.unwrap();
                    workspace.restore_drafts(window, cx);
                    assert_eq!(workspace.recovery.pending.len(), 1);
                    workspace.resolve_draft(0, true, window, cx);
                    assert!(workspace.recovery.pending.is_empty());

                    let id = workspace.active.unwrap();
                    let doc = workspace.session.get(id).unwrap();
                    assert!(doc.dirty);
                    assert_eq!(doc.info.pages.len(), 2);
                    assert_ne!(workspace.documents.get_id(id).unwrap().path, original);
                    assert_eq!(
                        workspace.documents.get_id(original_id).unwrap().file_bytes,
                        replacement
                    );
                    assert_eq!(fs::read(&original).unwrap(), *replacement);
                    assert!(workspace.save(id, Some(copy.clone()), cx));
                    assert!(copy.is_file());
                    assert!(workspace.recovery.written.is_empty());
                    assert_eq!(fs::read_dir(data.join("recovery")).unwrap().count(), 0);
                    workspace
                })
            })
        });
        cx.foreground_executor().block_test(opened).unwrap();
    }

    #[gpui_kit::test]
    fn restores_an_encrypted_recovery_snapshot_with_its_password(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("data");
        let original = directory.path().join("Private.pdf");
        let blank = Session::new().create_blank(612., 792., 1).unwrap();
        fs::write(&original, &*blank).unwrap();
        let opened = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::settings::initialize(&data, cx);
            gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                cx.new(|cx| {
                    let mut workspace = Workspace::new(window, cx);
                    workspace.window_state.directory = Some(data.clone());
                    workspace.open_path(original.clone(), cx);
                    let id = workspace.active.unwrap();
                    assert!(workspace.apply_edit(
                        id,
                        Edit::Protect(Protection {
                            open_password: Some("recovery fixture".into()),
                            ..Protection::default()
                        }),
                        0,
                        cx
                    ));
                    workspace.checkpoint_drafts(cx);
                    workspace.recovery = Recovery::new(cx);
                    workspace.close(id, cx);
                    workspace.restore_drafts(window, cx);
                    workspace.resolve_draft(0, true, window, cx);
                    let (index, field) = workspace.recovery.password.clone().unwrap();
                    assert_eq!(index, 0);
                    field.update(cx, |field, cx| {
                        field.set_value("recovery fixture", window, cx)
                    });
                    workspace.submit_recovery_password(window, cx);
                    assert!(workspace.recovery.pending.is_empty());
                    let doc = workspace.session.get(workspace.active.unwrap()).unwrap();
                    assert!(doc.info.encrypted && doc.dirty);
                    assert_eq!(fs::read(&original).unwrap(), *blank);
                    workspace
                })
            })
        });
        cx.foreground_executor().block_test(opened).unwrap();
    }
}
