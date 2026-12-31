//! The one place where one looks for something: in the PDF in front, or in
//! all files.
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use fluent_bundle::FluentArgs;
use gpui_kit::{
    component::{
        button::Button,
        input::{InputEvent, InputState, MoveDown},
    },
    prelude::*,
    *,
};
use pdfcraft_engine::DocId;
use pdfcraft_render::{
    PageRenderer, PageText, RenderConfig, inspect, looks_like_pdf, text::find_in_text,
};
use shell::{
    explorer,
    find::{
        Found, Wanted,
        panel::{self, note, option, progress},
    },
    icons::COLOR_PDF,
    l10n::key,
    metrics,
    palette::Palette,
    panels::tools::segments,
    workspace::path_name,
};

use super::{Panel, Workspace, window::PdfFiles};
use crate::{
    l10n::{tr, tr_args},
    reader::text_request,
};

const LIMIT: usize = 1_000;
/// How long one writes on before the search starts.
const PAUSE: Duration = Duration::from_millis(45);
const FILES_PAUSE: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Scope {
    /// The PDF in front.
    Here,
    /// The files of the open folder, and the others that are open.
    Files,
}

/// The boxes of a match on its page, one for each line.
type Match = Vec<[f32; 4]>;

pub(crate) struct Find {
    input: Entity<InputState>,
    focus: FocusHandle,
    results_focus: FocusHandle,
    scope: Scope,
    asked: Wanted,
    /// Looks at the names of files, and at no text.
    names_only: bool,
    /// The panel that this one came in the place of, or a closed side.
    over: Option<Panel>,

    /// What was found in the PDF in front, by its pages.
    hits: BTreeMap<usize, Vec<Match>>,
    cursor: Option<(usize, usize)>,
    doc: Option<(DocId, u64)>,
    task: Option<Task<()>>,

    groups: Vec<Group>,
    scroll: ScrollHandle,
    more: bool,
    unread: usize,
    files_task: Option<Task<()>>,
    /// Where to go as soon as the file is in front.
    destination: Option<(PathBuf, Place)>,
    texts: ReadTexts,
    _change: Subscription,
}

/// What was found in a file, and in its name.
struct Group {
    path: PathBuf,
    named: Option<Range<usize>>,
    hits: Vec<Hit>,
}

#[derive(Clone, Copy)]
struct Place {
    page: usize,
    /// Where it starts in the text of the page.
    at: usize,
}

struct Hit {
    place: Place,
    excerpt: SharedString,
    highlight: Range<usize>,
}

enum Update {
    Found(Group),
    Unread,
    Limit,
}

/// What a file held when it was read.
#[derive(Clone, Copy, PartialEq)]
enum Version {
    Open(DocId, u64),
    Saved(SystemTime, u64),
}

/// The text of each page of the files that were searched, kept while they do
/// not change.
type ReadTexts = Arc<Mutex<HashMap<PathBuf, (Version, Arc<[String]>)>>>;

struct OpenPdf {
    path: PathBuf,
    version: Version,
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
    pages: usize,
}

impl Find {
    fn new(scope: Scope, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("search")));
        let change = cx.subscribe_in(&input, window, |workspace, _, event, window, cx| {
            let is_here = workspace.searches(Scope::Here);
            match event {
                InputEvent::Change => workspace.search_anew(window, cx),
                InputEvent::PressEnter { shift, .. } if is_here => {
                    workspace.find_step(!shift, window, cx);
                }
                _ => (),
            }
        });
        Self {
            input,
            focus: cx.focus_handle(),
            results_focus: cx.focus_handle(),
            scope,
            asked: Wanted::default(),
            names_only: false,
            over: None,
            hits: BTreeMap::new(),
            cursor: None,
            doc: None,
            task: None,
            groups: Vec::new(),
            scroll: ScrollHandle::new(),
            more: false,
            unread: 0,
            files_task: None,
            destination: None,
            texts: ReadTexts::default(),
            _change: change,
        }
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn ready_for_capture(&self) -> bool {
        self.asked.words.is_empty()
            || self.task.is_none()
                && self.files_task.is_none()
                && (self.cursor.is_some() || !self.groups.is_empty())
    }

    pub(super) fn focused(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    pub(crate) fn marks(
        &self,
        doc: (DocId, u64),
        page: usize,
    ) -> impl Iterator<Item = ([f32; 4], bool)> + '_ {
        self.hits
            .get(&page)
            .filter(move |_| self.doc == Some(doc))
            .into_iter()
            .flatten()
            .enumerate()
            .flat_map(move |(index, hit)| {
                hit.iter()
                    .copied()
                    .map(move |rect| (rect, self.cursor == Some((page, index))))
            })
    }

    fn clear_marks(&mut self) {
        self.task = None;
        self.hits.clear();
        self.cursor = None;
        self.doc = None;
    }

    fn step(&mut self, forward: bool) {
        use std::ops::Bound::{Excluded, Unbounded};
        let Some((page, hit)) = self.cursor else {
            return;
        };
        self.cursor = if forward {
            if hit + 1 < self.hits[&page].len() {
                Some((page, hit + 1))
            } else {
                self.hits
                    .range((Excluded(page), Unbounded))
                    .next()
                    .or_else(|| self.hits.first_key_value())
                    .map(|(&page, _)| (page, 0))
            }
        } else if hit > 0 {
            Some((page, hit - 1))
        } else {
            self.hits
                .range(..page)
                .next_back()
                .or_else(|| self.hits.last_key_value())
                .map(|(&page, hits)| (page, hits.len() - 1))
        };
    }

    fn found(&self) -> Found {
        let current = self.cursor.map_or(0, |(page, hit)| {
            let before = self.hits.range(..page).map(|(_, hits)| hits.len());
            before.sum::<usize>() + hit + 1
        });
        Found {
            current,
            total: self.hits.values().map(Vec::len).sum(),
            searching: self.task.is_some(),
        }
    }
}

fn matches(text: &PageText, wanted: &Wanted) -> Vec<(Range<usize>, Match)> {
    text.find_opts(&wanted.words, wanted.match_case, wanted.whole_words)
        .into_iter()
        .map(|hit| (hit.clone(), text.line_rects(hit)))
        .filter(|(_, rects)| !rects.is_empty())
        .collect()
}

/// The words around a match, and where it is in them.
fn excerpt(text: &str, found: Range<usize>) -> (SharedString, Range<usize>) {
    const BEFORE: usize = 24;
    const AFTER: usize = 96;
    let before = text[..found.start].char_indices().rev();
    let mut start = before
        .take(BEFORE)
        .last()
        .map_or(found.start, |(start, _)| start);
    // A word that is cut says nothing.
    if start > 0
        && let Some(gap) = text[start..found.start].find(char::is_whitespace)
    {
        start += gap;
    }
    start += text[start..found.start].len() - text[start..found.start].trim_start().len();
    let after = text[found.end..].char_indices().nth(AFTER);
    let end = after.map_or(text.len(), |(end, _)| found.end + end);
    let words = text[start..end].replace(['\n', '\r', '\t'], " ");
    (words.into(), found.start - start..found.end - start)
}

fn page_texts(bytes: Arc<Vec<u8>>, config: RenderConfig, pages: usize) -> Arc<[String]> {
    let mut renderer = PageRenderer::new(bytes, config);
    (0..pages)
        .map(|page| {
            let text = renderer.render(text_request(page)).text;
            text.map_or_else(String::new, |text| text.plain_text())
        })
        .collect()
}

/// None for a file that cannot be read without its password, or at all.
fn saved_texts(path: &Path, known: &ReadTexts) -> Option<Arc<[String]>> {
    let about = fs::metadata(path).ok()?;
    let version = Version::Saved(about.modified().ok()?, about.len());
    if let Some(texts) = known_texts(path, version, known) {
        return Some(texts);
    }
    let bytes = Arc::new(fs::read(path).ok()?);
    if !looks_like_pdf(&bytes) {
        return None;
    }
    let pages = inspect(bytes.clone(), None).ok()?.pages.len();
    let texts = page_texts(bytes, RenderConfig::default(), pages);
    keep_texts(path, version, &texts, known);
    Some(texts)
}

fn known_texts(path: &Path, version: Version, known: &ReadTexts) -> Option<Arc<[String]>> {
    let known = known.lock().ok()?;
    let (of, texts) = known.get(path)?;
    (*of == version).then(|| texts.clone())
}

fn keep_texts(path: &Path, version: Version, texts: &Arc<[String]>, known: &ReadTexts) {
    if let Ok(mut known) = known.lock() {
        known.insert(path.to_owned(), (version, texts.clone()));
    }
}

fn scan(
    open: Vec<OpenPdf>,
    root: Option<PathBuf>,
    wanted: &Wanted,
    names_only: bool,
    known: &ReadTexts,
    sender: &async_channel::Sender<Update>,
) {
    let Some(matcher) = wanted.matcher() else {
        return;
    };
    let mut files: Vec<_> = open
        .into_iter()
        .map(|open| (open.path.clone(), Some(open)))
        .collect();
    let folder = root.map(|root| explorer::files::<PdfFiles>(root, || sender.is_closed()));
    for path in folder.into_iter().flatten() {
        if files.iter().all(|(known, _)| *known != path) {
            files.push((path, None));
        }
    }
    let mut budget = LIMIT;
    for (path, open) in files {
        if sender.is_closed() {
            return;
        }
        let mut group = Group {
            named: matcher.find(&path_name(&path)).map(|found| found.range()),
            path,
            hits: Vec::new(),
        };
        let texts = match open {
            _ if names_only => Some(Arc::default()),
            Some(open) => known_texts(&open.path, open.version, known).or_else(|| {
                let texts = page_texts(open.bytes, open.config, open.pages);
                keep_texts(&open.path, open.version, &texts, known);
                Some(texts)
            }),
            None => saved_texts(&group.path, known),
        };
        if texts.is_none() && sender.send_blocking(Update::Unread).is_err() {
            return;
        }
        for (page, text) in texts.iter().flat_map(|texts| texts.iter()).enumerate() {
            let found = find_in_text(
                text,
                &wanted.words,
                wanted.match_case,
                wanted.whole_words,
                budget,
            );
            budget -= found.len();
            group.hits.extend(found.into_iter().map(|found| {
                let place = Place {
                    page,
                    at: found.start,
                };
                let (excerpt, highlight) = excerpt(text, found);
                Hit {
                    place,
                    excerpt,
                    highlight,
                }
            }));
            if budget == 0 {
                break;
            }
        }
        let is_some = group.named.is_some() || !group.hits.is_empty();
        if is_some && sender.send_blocking(Update::Found(group)).is_err() {
            return;
        }
        if budget == 0 {
            let _ = sender.send_blocking(Update::Limit);
            return;
        }
    }
}

impl Workspace {
    pub(super) fn init_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let scope = match self.active {
                Some(_) => Scope::Here,
                None => Scope::Files,
            };
            self.find = Some(Find::new(scope, window, cx));
        }
    }

    fn searches(&self, scope: Scope) -> bool {
        self.find.as_ref().is_some_and(|find| find.scope == scope)
    }

    /// Opens the panel where one looks for something: in `scope`, or where one
    /// did before.
    pub(super) fn open_search(
        &mut self,
        scope: Option<Scope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.init_search(window, cx);
        if !self.panel_visible(Panel::Search, cx) {
            let over = self.panel_beside(Panel::Search, cx);
            self.find.as_mut().unwrap().over = over;
            self.show_panel(Panel::Search, window, cx);
        }
        if let Some(scope) = scope.filter(|scope| !self.searches(*scope)) {
            self.search_in(scope, window, cx);
        }
        let input = self.find.as_ref().unwrap().input.clone();
        input.update(cx, |input, cx| {
            input.focus_handle(cx).focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    /// Goes back to the page, and to the panel that was there before.
    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let over = self.find.as_mut().and_then(|find| find.over.take());
        self.close_panel(Panel::Search, over, window, cx);
    }

    /// From the results one goes back to the words, and from there to the page.
    fn leave_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let find = self.find.as_ref().unwrap();
        if find.results_focus.contains_focused(window, cx) {
            find.input.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            self.close_search(window, cx);
        }
    }

    fn focus_search_results(&self, window: &mut Window, cx: &mut App) -> bool {
        let Some(find) = &self.find else {
            return false;
        };
        if find.groups.is_empty() || !find.input.focus_handle(cx).is_focused(window) {
            return false;
        }
        find.results_focus.focus(window, cx);
        window.focus_next(cx);
        true
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn search_for(
        &mut self,
        words: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(find) = &self.find {
            find.input
                .update(cx, |input, cx| input.set_value(words, window, cx));
            self.search_anew(window, cx);
        }
    }

    fn search_in(&mut self, scope: Scope, window: &Window, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            find.scope = scope;
            self.search_anew(window, cx);
        }
    }

    fn search_anew(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        find.asked.words = find.input.read(cx).value().trim().to_owned().into();
        find.destination = None;
        find.clear_marks();
        find.files_task = None;
        find.groups.clear();
        match find.scope {
            Scope::Here => self.search_here(true, window, cx),
            Scope::Files => self.search_files(window, cx),
        }
        cx.notify();
    }

    /// The marks follow what is in front, and a place that was chosen in a
    /// file shows as soon as the file does.
    pub(super) fn follow_search(&mut self, window: &Window, cx: &mut Context<Self>) {
        let front = self.active.and_then(|id| self.session.get(id));
        let front = front.map(|doc| (doc.id, doc.edit_generation()));
        let path = self
            .active
            .and_then(|id| self.documents.get_id(id))
            .map(|doc| doc.path.as_path());
        let Some(find) = &mut self.find else {
            return;
        };
        if let Some((_, place)) = find
            .destination
            .take_if(|(wanted, _)| Some(wanted.as_path()) == path)
        {
            self.show_place(place, window, cx);
        } else if find.scope == Scope::Here && find.doc != front {
            self.search_here(false, window, cx);
        }
    }

    /// Looks through the PDF in front from the page that shows, and `goes` to
    /// the first place.
    fn search_here(&mut self, goes: bool, window: &Window, cx: &mut Context<Self>) {
        let from = self.current_page().unwrap_or(0);
        let Some(find) = &mut self.find else {
            return;
        };
        find.clear_marks();
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return;
        };
        let (id, generation) = (doc.id, doc.edit_generation());
        find.doc = Some((id, generation));
        if find.asked.words.is_empty() {
            return;
        }
        let config = self.session.render_config(id).expect("open document");
        let bytes = doc.display.clone();
        let count = doc.info.pages.len();
        let from = from.min(count);
        let wanted = find.asked.clone();
        find.task = Some(cx.spawn_in(window, async move |entity, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(PAUSE).await;
            let (send, results) = async_channel::bounded(2);
            let worker = executor.spawn(async move {
                let mut renderer = PageRenderer::new(bytes, config);
                for page in (from..count).chain(0..from) {
                    let text = renderer.render(text_request(page)).text;
                    let hits = text.map_or_else(Vec::new, |text| matches(&text, &wanted));
                    let hits: Vec<_> = hits.into_iter().map(|(_, rects)| rects).collect();
                    if (!hits.is_empty() && send.send((page, hits)).await.is_err())
                        || send.is_closed()
                    {
                        break;
                    }
                }
            });
            while let Ok((page, hits)) = results.recv().await {
                let updated = entity.update_in(cx, |workspace, _, cx| {
                    let Some(find) = &mut workspace.find else {
                        return;
                    };
                    find.hits.insert(page, hits);
                    if find.cursor.is_none() {
                        find.cursor = Some((page, 0));
                        if goes {
                            workspace.reveal_match(false, cx);
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            worker.await;
            let _ = entity.update(cx, |workspace, cx| {
                if let Some(find) = &mut workspace.find {
                    find.task = None;
                }
                cx.notify();
            });
        }));
    }

    /// Marks what was found on one page of the PDF in front, and goes there.
    fn show_place(&mut self, place: Place, window: &Window, cx: &mut Context<Self>) {
        let (Some(find), Some(doc)) = (
            self.find.as_mut(),
            self.active.and_then(|id| self.session.get(id)),
        ) else {
            return;
        };
        find.clear_marks();
        let (id, generation) = (doc.id, doc.edit_generation());
        find.doc = Some((id, generation));
        let config = self.session.render_config(id).expect("open document");
        let bytes = doc.display.clone();
        let wanted = find.asked.clone();
        let task = cx.background_spawn(async move {
            let mut renderer = PageRenderer::new(bytes, config);
            let text = renderer.render(text_request(place.page)).text?;
            let found = matches(&text, &wanted);
            let distance = |glyphs: &Range<usize>| {
                let before = text.text_of(0..glyphs.start).len();
                before.abs_diff(place.at)
            };
            let nearest = (0..found.len()).min_by_key(|&index| distance(&found[index].0))?;
            let hits: Vec<_> = found.into_iter().map(|(_, rects)| rects).collect();
            Some((hits, nearest))
        });
        find.task = Some(cx.spawn_in(window, async move |entity, cx| {
            let found = task.await;
            let _ = entity.update(cx, |workspace, cx| {
                let Some(find) = &mut workspace.find else {
                    return;
                };
                find.task = None;
                if let Some((hits, nearest)) = found {
                    find.hits.insert(place.page, hits);
                    find.cursor = Some((place.page, nearest));
                    workspace.reveal_match(true, cx);
                }
                cx.notify();
            });
        }));
    }

    fn search_files(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        find.more = false;
        find.unread = 0;
        find.scroll.set_offset(Point::default());
        if find.asked.words.is_empty() {
            return;
        }
        let open: Vec<_> = self
            .documents
            .iter()
            .filter_map(|tab| {
                let doc = self.session.get(tab.id)?;
                Some(OpenPdf {
                    path: tab.path.clone(),
                    version: Version::Open(doc.id, doc.edit_generation()),
                    bytes: doc.display.clone(),
                    config: self.session.render_config(doc.id)?,
                    pages: doc.info.pages.len(),
                })
            })
            .collect();
        let tree = self.window_state.tree.as_ref();
        let root = tree.map(|tree| tree.root.clone());
        let wanted = find.asked.clone();
        let names_only = find.names_only;
        let known = find.texts.clone();
        find.files_task = Some(cx.spawn_in(window, async move |entity, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(FILES_PAUSE).await;
            let (sender, receiver) = async_channel::bounded(4);
            let worker = executor.spawn(async move {
                scan(open, root, &wanted, names_only, &known, &sender);
            });
            while let Ok(update) = receiver.recv().await {
                let updated = entity.update(cx, |workspace, cx| {
                    let Some(find) = &mut workspace.find else {
                        return;
                    };
                    match update {
                        Update::Found(group) => find.groups.push(group),
                        Update::Unread => find.unread += 1,
                        Update::Limit => find.more = true,
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            worker.await;
            let _ = entity.update(cx, |workspace, cx| {
                if let Some(find) = &mut workspace.find {
                    find.files_task = None;
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn find_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panel_visible(Panel::Search, cx) || !self.searches(Scope::Here) {
            self.open_search(Some(Scope::Here), window, cx);
        } else if let Some(find) = &mut self.find {
            find.step(forward);
            self.reveal_match(true, cx);
        }
    }

    fn reveal_match(&mut self, history: bool, cx: &mut Context<Self>) {
        let Some(find) = &self.find else {
            return;
        };
        let (Some((id, _)), Some((page, index))) = (find.doc, find.cursor) else {
            return;
        };
        let [left, top, right, bottom] = find.hits[&page][index][0];
        let before = self.active_visit();
        if let Some(tab) = self.documents.get_id(id) {
            tab.reader
                .reveal(page, [(left + right) / 2., (top + bottom) / 2.]);
        }
        if history && let Some(after) = self.active_visit() {
            self.window_state.history.record(before, after);
        }
        cx.notify();
    }

    fn open_found(
        &mut self,
        path: &Path,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(find) = &mut self.find {
            find.destination = place.map(|place| (path.to_owned(), place));
        }
        self.queue_open([path.to_owned()], cx);
        self.focus.focus(window, cx);
    }

    /// How much was found, once the search is over.
    pub(super) fn search_count(&self) -> Option<usize> {
        let find = self.find.as_ref()?;
        if find.asked.words.is_empty() {
            return None;
        }
        if find.scope == Scope::Here {
            let found = find.found();
            return (self.active.is_some() && !found.searching).then_some(found.total);
        }
        let groups = find.groups.iter();
        let count = groups.map(|one| usize::from(one.named.is_some()) + one.hits.len());
        find.files_task.is_none().then(|| count.sum())
    }

    pub(super) fn search_panel(&self, p: Palette, cx: &Context<Self>) -> AnyElement {
        let Some(find) = &self.find else {
            return div().into_any_element();
        };
        let has_words = !find.asked.words.is_empty();
        let is_here = find.scope == Scope::Here;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(Pixels::ZERO)
            .track_focus(&find.focus)
            .capture_action(cx.listener(|workspace, _: &MoveDown, window, cx| {
                if workspace.focus_search_results(window, cx) {
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(|workspace, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    workspace.leave_search(window, cx);
                    cx.stop_propagation();
                    window.prevent_default();
                }
            }))
            .child(self.search_controls(find, p, cx))
            .when(is_here && self.active.is_none(), |panel| {
                panel.child(note(tr("search-nothing-in-front"), p, cx))
            })
            .when(is_here && self.active.is_some() && has_words, |panel| {
                panel.child(
                    div()
                        .flex_shrink_0()
                        .px(metrics::CONTROL_PAD)
                        .child(progress(find.found(), Self::find_step, p, cx)),
                )
            })
            .when(!is_here && has_words, |panel| {
                panel.child(self.search_results(find, p, cx))
            })
            .into_any_element()
    }

    fn search_controls(&self, find: &Find, p: Palette, cx: &Context<Self>) -> Div {
        let scopes = [
            ("search-here", Scope::Here, key("search-in-pdf")),
            ("search-files", Scope::Files, key("search-in-files")),
        ]
        .map(|(id, scope, label)| {
            option(id, tr(label), find.scope == scope, p, cx)
                .h(metrics::control_small(cx))
                .on_click(cx.listener(move |workspace, _, window, cx| {
                    workspace.search_in(scope, window, cx);
                }))
        });
        type Turn = fn(&mut Find);
        let options: [(_, bool, bool, Turn); 3] = [
            (
                key("find-match-case"),
                true,
                find.asked.match_case,
                |find| {
                    find.asked.match_case = !find.asked.match_case;
                },
            ),
            (
                key("find-whole-word"),
                true,
                find.asked.whole_words,
                |find| {
                    find.asked.whole_words = !find.asked.whole_words;
                },
            ),
            (
                key("search-names"),
                find.scope == Scope::Files,
                find.names_only,
                |find| find.names_only = !find.names_only,
            ),
        ];
        let options = options.into_iter().filter(|(_, shown, ..)| *shown);
        let options = options.map(|(id, _, is_on, turn)| {
            option(id, tr(id), is_on, p, cx).on_click(cx.listener(
                move |workspace, _, window, cx| {
                    if let Some(find) = &mut workspace.find {
                        turn(find);
                    }
                    workspace.search_anew(window, cx);
                },
            ))
        });
        panel::controls(&find.input, segments(p, scopes), options, cx)
    }

    fn search_results(&self, find: &Find, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let tree = self.window_state.tree.as_ref();
        let root = tree.map(|tree| tree.root.as_path());
        let is_nowhere = root.is_none() && self.documents.iter().next().is_none();
        let outcome = if is_nowhere {
            Some("search-nowhere")
        } else if find.files_task.is_some() {
            Some("search-running")
        } else if find.more {
            Some("search-more")
        } else if find.groups.is_empty() {
            Some("search-none")
        } else {
            None
        };
        let unread = (find.unread > 0).then(|| {
            let mut args = FluentArgs::new();
            args.set("count", find.unread);
            tr_args("search-unread", &args)
        });
        let groups = find.groups.iter().enumerate().map(|(index, group)| {
            let name = path_name(&group.path);
            let inside = root.and_then(|root| group.path.strip_prefix(root).ok());
            let label = inside.map_or_else(
                || name.clone(),
                |path| path.to_string_lossy().into_owned().into(),
            );
            let start = label.len() - name.len();
            let named = group.named.clone();
            let named = named.map(|named| named.start + start..named.end + start);
            let id = SharedString::from(format!("search-file-{index}"));
            let path = group.path.clone();
            let file = panel::row(id.clone(), Some(COLOR_PDF), label, named, p, cx)
                .font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(move |workspace, _, window, cx| {
                    workspace.open_found(&path, None, window, cx);
                }));
            let hits = group.hits.iter().enumerate();
            let hits = hits.map(|(at, hit)| self.found_row((index, at), group, hit, p, cx));
            std::iter::once((id, file)).chain(hits).collect()
        });
        let notes = outcome.map(tr).into_iter().chain(unread);
        panel::results(
            groups,
            notes,
            &find.input,
            &find.results_focus,
            &find.scroll,
            p,
            cx,
        )
    }

    fn found_row(
        &self,
        (group_index, index): (usize, usize),
        group: &Group,
        hit: &Hit,
        p: Palette,
        cx: &Context<Self>,
    ) -> (SharedString, Button) {
        let id = SharedString::from(format!("search-hit-{group_index}-{index}"));
        let mut args = FluentArgs::new();
        args.set("page", hit.place.page + 1);
        let page = tr_args("page-number", &args);
        let words = Some(hit.highlight.clone());
        let place = hit.place;
        let path = group.path.clone();
        let row = panel::row(id.clone(), None, hit.excerpt.clone(), words, p, cx)
            .accessibility_label(format!("{page}: {}", hit.excerpt))
            .child(
                div()
                    .flex_shrink_0()
                    .pl(metrics::S8)
                    .text_size(metrics::text_small(cx))
                    .text_color(p.muted)
                    .child((hit.place.page + 1).to_string()),
            )
            .on_click(cx.listener(move |workspace, _, window, cx| {
                workspace.open_found(&path, Some(place), window, cx);
            }));
        (id, row)
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_engine::Session;
    use pdfcraft_render::{PageRenderer, RenderConfig};
    use shell::find::Wanted;

    use super::{excerpt, matches, text_request};

    #[test]
    fn finds_words_with_case_and_whitespace_using_pdfcraft_glyph_marks() {
        let bytes = Session::new()
            .create_from_text("Test", "Word sword WORD\nNext")
            .unwrap();
        let mut renderer = PageRenderer::new(bytes, RenderConfig::default());
        let text = renderer.render(text_request(0)).text.unwrap();
        let find = |words: &'static str, match_case, whole_words| {
            let wanted = Wanted {
                words: words.into(),
                match_case,
                whole_words,
            };
            matches(&text, &wanted)
        };
        assert_eq!(find("word", false, false).len(), 3);
        assert_eq!(find("word", false, true).len(), 2);
        assert_eq!(find("Word", true, true).len(), 1);
        assert_eq!(find("WORD Next", true, true)[0].1.len(), 2);
    }

    #[test]
    fn an_excerpt_starts_with_a_whole_word_and_keeps_the_match() {
        for (text, words) in [
            ("The “Lessor” means the party\nnamed first below.", "named"),
            ("é", "é"),
            ("named", "named"),
        ] {
            let at = text.find(words).unwrap();
            let (shown, found) = excerpt(text, at..at + words.len());
            assert_eq!(&shown[found], words);
            assert!(!shown.starts_with(char::is_whitespace) && !shown.contains('\n'));
        }
    }
}
