use std::{fmt::Write, path::Path};

use async_channel::Sender;
use shell::{PageScrollbar, title_bar::TitleTab};
use zeroize::Zeroizing;

use self::model::{Change, Comparison, Rect, VisualSource};
use super::{
    diagnostics::Diagnostic,
    editing::{atomic_target, publish_output},
    window::Tab,
    *,
};
use crate::ocr::Progress;

mod align;
mod model;
mod source;
mod view;

#[cfg(test)]
mod tests;

actions!(
    pdf,
    [CompareWith, ComparePrevious, CompareNext, CompareExport]
);

#[derive(Default)]
pub(super) struct CompareTabs {
    tabs: Vec<ComparisonTab>,
    next_id: usize,
    pub(super) active: Option<usize>,
    painted: Option<usize>,
}

struct ComparisonTab {
    id: usize,
    source_tab: DocId,
    paths: [PathBuf; 2],
    title: SharedString,
    state: State,
    job: Option<Job>,
    canvas: view::Canvas,
    list: PageScrollbar<UniformListScrollHandle>,
}

enum State {
    Loading { preparing: bool },
    Failed(Failure),
    Ready(Box<Ready>),
}

#[derive(Debug)]
enum Failure {
    Message(SharedString),
    Ocr(Box<Diagnostic>),
}

impl From<SharedString> for Failure {
    fn from(message: SharedString) -> Self {
        Self::Message(message)
    }
}

impl Failure {
    fn summary(&self) -> SharedString {
        match self {
            Self::Message(message) => message.clone(),
            Self::Ocr(diagnostic) => diagnostic.summary(),
        }
    }
}

struct Ready {
    session: Session,
    ids: [DocId; 2],
    rows: Arc<[model::PagePair]>,
    text: Arc<[Arc<Change>]>,
    shown: Arc<[Arc<Change>]>,
    marks: PageMarks,
    visual: Visual,
    selected: Option<usize>,
}

enum Visual {
    Off,
    Loading,
    Ready {
        changes: Arc<[Arc<Change>]>,
        visible: bool,
    },
    Failed(SharedString),
}

#[derive(Default)]
struct Cancellation(crate::ocr::Cancellation);

impl Cancellation {
    fn check(&self) -> Result<(), SharedString> {
        if self.0.is_cancelled() {
            return Err(tr("compare-cancelled"));
        }
        Ok(())
    }

    fn cancel(&self) {
        self.0.cancel();
    }
}

struct Job {
    cancel: Arc<Cancellation>,
    _task: Task<()>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

type Bytes = Arc<Vec<u8>>;
type Snapshot = (Bytes, Option<Zeroizing<String>>);
type PageMarks = [Vec<Vec<(usize, Rect)>>; 2];

impl Ready {
    fn new((session, ids, comparison): (Session, [DocId; 2], Comparison)) -> Self {
        let text: Arc<_> = comparison.text.into_iter().map(Arc::new).collect();
        let marks = Self::page_marks(comparison.rows.len(), &text);
        Self {
            session,
            ids,
            rows: comparison.rows,
            shown: Arc::clone(&text),
            marks,
            text,
            visual: Visual::Off,
            selected: None,
        }
    }

    fn set_visual(&mut self, visual: Visual) {
        self.shown = if let Visual::Ready {
            changes: appearance,
            visible: true,
        } = &visual
        {
            let mut shown: Vec<_> = self.text.iter().chain(appearance.iter()).cloned().collect();
            shown.sort_by_key(|change| change.row);
            shown.into()
        } else {
            self.text.clone()
        };
        self.marks = Self::page_marks(self.rows.len(), &self.shown);
        self.selected = None;
        self.visual = visual;
    }

    fn page_marks(rows: usize, changes: &[Arc<Change>]) -> PageMarks {
        let mut pages = [vec![Vec::new(); rows], vec![Vec::new(); rows]];
        // Paint appearance first so it never covers a text mark.
        for appearance in [true, false] {
            for (index, change) in changes.iter().enumerate() {
                if (change.kind == model::ChangeKind::Appearance) != appearance {
                    continue;
                }
                for (side, pages) in pages.iter_mut().enumerate() {
                    for mark in &change.sides[side].marks {
                        pages[mark.row].push((index, mark.rect));
                    }
                }
            }
        }
        pages
    }
}

fn load(
    paths: &[PathBuf; 2],
    snapshots: [Option<Snapshot>; 2],
    cancel: &Cancellation,
    progress: Option<&Sender<Progress>>,
) -> Result<(Session, [DocId; 2], Comparison), Failure> {
    let mut session = Session::new();
    session.set_javascript(false);
    let mut open = |path: &PathBuf, snapshot: Option<Snapshot>| {
        cancel.check()?;
        let name = file_name(path);
        let (bytes, password) = match snapshot {
            Some(snapshot) => snapshot,
            None => (
                Arc::new(fs::read(path).map_err(|error| named_error(&name, error))?),
                None,
            ),
        };
        session
            .open(&name, None, bytes, password.as_deref().map(String::as_str))
            .map_err(|error| {
                if matches!(
                    error,
                    pdfcraft_render::OpenError::NeedsPassword
                        | pdfcraft_render::OpenError::WrongPassword
                ) {
                    let mut args = FluentArgs::new();
                    args.set("name", name.as_str());
                    tr_args("compare-locked", &args)
                } else {
                    named_error(&name, error)
                }
            })
    };
    let [old, new] = snapshots;
    let ids = [open(&paths[0], old)?, open(&paths[1], new)?];
    let comparison = Comparison::build(&session, ids, cancel, progress)?;
    Ok((session, ids, comparison))
}

fn report_pdf(report: &str) -> std::io::Result<Vec<u8>> {
    let (doc, _) = pdfcraft_create::from_text_escaped(
        &tr("compare-report"),
        report,
        pdfcraft_create::LETTER,
        11.,
    )
    .map_err(std::io::Error::other)?;
    pdfcraft_cos::write_full(&doc, &Default::default()).map_err(std::io::Error::other)
}

fn named_error(name: &str, error: impl std::fmt::Display) -> SharedString {
    let mut args = FluentArgs::new();
    args.set("name", name);
    args.set("error", crate::l10n::engine_message(error));
    tr_args("compare-open-error", &args)
}

fn compare_error(error: impl std::fmt::Display) -> SharedString {
    let mut args = FluentArgs::new();
    args.set("error", crate::l10n::engine_message(error));
    tr_args("compare-error", &args)
}

fn title(paths: &[PathBuf; 2]) -> SharedString {
    let mut args = FluentArgs::new();
    args.set("old", file_name(&paths[0]));
    args.set("new", file_name(&paths[1]));
    tr_args("compare-title", &args)
}

impl CompareTabs {
    pub(super) fn ids(&self) -> impl Iterator<Item = usize> + '_ {
        self.tabs.iter().map(|tab| tab.id)
    }

    pub(super) fn title_tabs(&self, p: Palette) -> impl Iterator<Item = TitleTab<Tab>> + '_ {
        self.tabs.iter().map(move |tab| TitleTab {
            id: Tab::Compare(tab.id),
            element: ("comparison-tab", tab.id).into(),
            close: ("close-comparison-tab", tab.id).into(),
            title: tab.title.clone(),
            tooltip: tab.title.clone(),
            dirty: false,
            sign: CommandIcon::new(COLOR_PDF, CommandFamily::Red, p),
            badges: Vec::new(),
            file: None,
            contents: None,
            rename: None,
            draggable: false,
            wrap: None,
        })
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn ready_for_capture(&self) -> bool {
        self.tabs
            .iter()
            .find(|tab| Some(tab.id) == self.active)
            .is_some_and(|tab| {
                matches!(tab.state, State::Ready(_)) && tab.canvas.ready_for_capture()
            })
    }

    fn active_mut(&mut self) -> Option<&mut ComparisonTab> {
        self.tabs.iter_mut().find(|tab| Some(tab.id) == self.active)
    }

    pub(super) fn prepare(&mut self, window: &mut Window) {
        let next = self.active;
        if self.painted != next
            && let Some(previous) = self
                .tabs
                .iter_mut()
                .find(|tab| Some(tab.id) == self.painted)
        {
            previous.suspend(window);
        }
        self.painted = next;
    }
}

impl ComparisonTab {
    fn suspend(&mut self, window: &mut Window) {
        if let State::Ready(ready) = &self.state {
            self.canvas.release(&ready.session, window);
        }
    }
}

impl Workspace {
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn stage_compare_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut documents = self.documents.iter();
        let Some((old, new)) = documents.next().zip(documents.next()) else {
            panic!("Pass the original and revised PDFs to the compare capture");
        };
        self.start_comparison(
            old.id,
            old.path.clone(),
            self.compare_snapshot(old.id),
            new.path.clone(),
            window,
            cx,
        );
    }

    pub(super) fn can_compare(&self) -> bool {
        self.active
            .and_then(|id| self.session.get(id))
            .is_some_and(|doc| doc.allows_copying())
    }

    fn compare_snapshot(&self, id: DocId) -> Option<Snapshot> {
        let source = self.session.get(id)?;
        Some((
            source.bytes.clone(),
            source.password.clone().map(Zeroizing::new),
        ))
    }

    fn compare_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_compare() {
            return;
        }
        let source = self.active.expect("active PDF");
        let Some(tab) = self.documents.get_id(source) else {
            return;
        };
        let path = tab.path.clone();
        let snapshot = self.compare_snapshot(source);
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("compare-with")),
        });
        cx.spawn_in(window, async move |entity, cx| {
            let Ok(Ok(Some(paths))) = response.await else {
                return;
            };
            let Some(other) = paths.into_iter().next() else {
                return;
            };
            let _ = entity.update_in(cx, |workspace, window, cx| {
                workspace.start_comparison(source, path, snapshot, other, window, cx);
            });
        })
        .detach();
    }

    fn start_comparison(
        &mut self,
        source: DocId,
        path: PathBuf,
        snapshot: Option<Snapshot>,
        other: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let other_snapshot = self
            .documents
            .iter()
            .find(|doc| doc.id != source && doc.path == other)
            .and_then(|doc| self.compare_snapshot(doc.id));
        let paths = [path, other];
        let id = self.compare.next_id;
        self.compare.next_id += 1;
        let title = title(&paths);
        let worker_paths = paths.clone();
        let cancel = Arc::new(Cancellation::default());
        let worker_cancel = cancel.clone();
        let job = cx.spawn(async move |entity, cx| {
            let (progress, updates) = async_channel::unbounded();
            let load = cx.background_executor().spawn(async move {
                load(
                    &worker_paths,
                    [snapshot, other_snapshot],
                    &worker_cancel,
                    Some(&progress),
                )
            });
            let result = futures_lite::future::or(load, async {
                while let Ok(update) = updates.recv().await {
                    let _ = entity.update(cx, |workspace, cx| {
                        if let Some(tab) =
                            workspace.compare.tabs.iter_mut().find(|tab| tab.id == id)
                            && let State::Loading { preparing } = &mut tab.state
                        {
                            let next = update == Progress::Preparing;
                            if *preparing != next {
                                *preparing = next;
                                cx.notify();
                            }
                        }
                    });
                }
                std::future::pending().await
            })
            .await;
            let _ = entity.update(cx, |workspace, cx| {
                if let Some(tab) = workspace.compare.tabs.iter_mut().find(|tab| tab.id == id) {
                    tab.state = match result {
                        Ok(ready) => State::Ready(Box::new(Ready::new(ready))),
                        Err(error) => State::Failed(error),
                    };
                    tab.job = None;
                    cx.notify();
                }
            });
        });
        self.compare.tabs.push(ComparisonTab {
            id,
            source_tab: source,
            paths,
            title,
            state: State::Loading { preparing: false },
            job: Some(Job { cancel, _task: job }),
            canvas: view::Canvas::default(),
            list: PageScrollbar::new(UniformListScrollHandle::new()),
        });
        self.activate_comparison(id, cx);
        self.panel_pending = Some(Panel::Changes);
        self.focus.focus(window, cx);
    }

    pub(super) fn activate_comparison(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) {
            let _ = tab.reader.end_space_pan();
        }
        self.active = None;
        self.screens.active = None;
        self.compare.active = Some(id);
        self.page_jump = None;
        self.status = None;
        cx.notify();
    }

    pub(super) fn close_comparison(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.compare.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let mut closed = self.compare.tabs.remove(index);
        closed.suspend(window);
        if self.compare.active == Some(id) {
            self.compare.active = self
                .compare
                .tabs
                .get(index)
                .or_else(|| self.compare.tabs.last())
                .map(|tab| tab.id);
            if self.compare.active.is_none()
                && let Some(tab) = self
                    .documents
                    .get_id(closed.source_tab)
                    .or_else(|| self.documents.iter().last())
            {
                self.activate_document(tab.id, cx);
            }
        }
        cx.notify();
    }

    fn compare_select(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.compare.active_mut() else {
            return;
        };
        let State::Ready(ready) = &mut tab.state else {
            return;
        };
        if let Some(change) = ready.shown.get(index) {
            ready.selected = Some(index);
            tab.canvas.reveal(change);
            tab.list.handle().scroll_to_item(index, ScrollStrategy::Top);
            cx.notify();
        }
    }

    fn compare_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.compare.active_mut() else {
            return;
        };
        let State::Ready(ready) = &tab.state else {
            return;
        };
        let count = ready.shown.len();
        if count == 0 {
            return;
        }
        let index = match ready.selected {
            None if forward => 0,
            None => count - 1,
            Some(i) if forward => (i + 1) % count,
            Some(i) => (i + count - 1) % count,
        };
        self.compare_select(index, cx);
    }

    fn compare_images(&mut self, images: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.compare.active_mut() else {
            return;
        };
        let State::Ready(ready) = &mut tab.state else {
            return;
        };
        if let Visual::Ready { changes, visible } = &ready.visual {
            if *visible != images {
                ready.set_visual(Visual::Ready {
                    changes: changes.clone(),
                    visible: images,
                });
            }
        } else if !images && matches!(ready.visual, Visual::Loading) {
            tab.job = None;
            ready.set_visual(Visual::Off);
        } else if images && matches!(ready.visual, Visual::Off | Visual::Failed(_)) {
            let id = tab.id;
            let sources = ready.ids.map(|doc| VisualSource::new(&ready.session, doc));
            let rows = ready.rows.clone();
            let cancel = Arc::new(Cancellation::default());
            let worker_cancel = cancel.clone();
            ready.set_visual(Visual::Loading);
            let task = cx.spawn(async move |entity, cx| {
                let worker = worker_cancel.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { model::appearance(sources, &rows, &worker) })
                    .await;
                let _ = entity.update(cx, |workspace, cx| {
                    let Some(tab) = workspace.compare.tabs.iter_mut().find(|tab| tab.id == id)
                    else {
                        return;
                    };
                    if !tab
                        .job
                        .as_ref()
                        .is_some_and(|job| Arc::ptr_eq(&job.cancel, &worker_cancel))
                    {
                        return;
                    }
                    if let State::Ready(ready) = &mut tab.state {
                        ready.set_visual(match result {
                            Ok(changes) => Visual::Ready {
                                changes: changes.into_iter().map(Arc::new).collect(),
                                visible: true,
                            },
                            Err(error) => Visual::Failed(error),
                        });
                        cx.notify();
                    }
                    tab.job = None;
                });
            });
            tab.job = Some(Job {
                cancel,
                _task: task,
            });
        }
        cx.notify();
    }

    fn compare_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.compare.active_mut() else {
            return;
        };
        let State::Ready(ready) = &tab.state else {
            return;
        };
        if matches!(ready.visual, Visual::Loading) {
            return;
        }
        let changes = ready.shown.clone();
        let sources = tab.paths.clone();
        let directory = sources[1].parent().unwrap_or(Path::new("."));
        let response = cx.prompt_for_new_path(directory, Some(&tr("compare-report-filename")));
        cx.spawn_in(window, async move |entity, cx| {
            let Ok(Ok(Some(mut path))) = response.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("pdf");
            }
            let target = entity.update(cx, |workspace, _| {
                let target = atomic_target(&path)?;
                let protected = sources
                    .iter()
                    .chain(workspace.documents.iter().map(|tab| &tab.path));
                if protected
                    .into_iter()
                    .any(|source| atomic_target(source).is_ok_and(|source| source == target))
                {
                    return Err(std::io::Error::other(
                        tr("compare-report-overwrite").to_string(),
                    ));
                }
                Ok((target, workspace.publish_directory()?))
            });
            let Ok(target) = target else { return };
            let result = match target {
                Ok((target, directory)) => {
                    cx.background_executor()
                        .spawn(async move {
                            let report = view::report(&sources, &changes);
                            let bytes = report_pdf(&report)?;
                            let output = publish_output(&directory, &target, &bytes)?;
                            Ok((target, output))
                        })
                        .await
                }
                Err(error) => Err(error),
            };
            let _ = entity.update(cx, |workspace, cx| {
                match result {
                    Ok((target, output)) => {
                        workspace.finish_output(&target, output);
                        workspace.status = Some(tr("compare-report-saved"));
                    }
                    Err(error) => workspace.report_path_error(&path, error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn compare_bindings(root: Div, cx: &Context<Self>) -> Div {
        root.on_command(cx.listener(|workspace, _: &CompareWith, window, cx| {
            workspace.compare_dialog(window, cx)
        }))
        .on_command(
            cx.listener(|workspace, _: &ComparePrevious, _, cx| workspace.compare_step(false, cx)),
        )
        .on_command(
            cx.listener(|workspace, _: &CompareNext, _, cx| workspace.compare_step(true, cx)),
        )
        .on_command(cx.listener(|workspace, _: &CompareExport, window, cx| {
            workspace.compare_export(window, cx)
        }))
    }
}
