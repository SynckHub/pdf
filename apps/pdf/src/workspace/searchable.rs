use shell::statistics::Commands as _;
use std::{collections::HashMap, time::Duration};

use fluent_bundle::FluentArgs;
use gpui_kit::{
    component::{
        Disableable as _,
        input::{Input, InputEvent, InputState},
    },
    prelude::*,
    *,
};
use pdfcraft_engine::{
    DocId,
    ocr::{PlacedWord, low_confidence},
    print::{Subset, select_pages},
};
use pdfcraft_render::PageInfo;
use shell::{
    l10n::key,
    metrics,
    palette::Palette,
    widgets::{ButtonLabel as _, banner, button},
};

use super::{Ribbon, Workspace, diagnostics::Diagnostic};
use crate::{
    l10n::{tr, tr_args},
    ocr::{self, Cancellation, Error, Progress, Scan},
    reader::{TextPoint, TextSelection},
    tool::Tool,
};

actions!(pdf, [MakeSearchable]);

// Vision's first model compile exceeded five minutes under contention.
const RECOGNITION_TIMEOUT: Duration =
    Duration::from_secs(if cfg!(target_os = "macos") { 360 } else { 180 });

#[derive(Clone, Copy)]
enum Stage {
    Raster,
    PrepareRecognition,
    Recognize,
}

struct Job {
    id: DocId,
    generation: u64,
    page: usize,
    index: usize,
    total: usize,
    stage: Stage,
    cancel: Cancellation,
}

struct Review {
    generation: u64,
    pages: HashMap<usize, Vec<PlacedWord>>,
}

struct RangeInput {
    id: DocId,
    generation: u64,
    pages: Entity<InputState>,
    language: Entity<InputState>,
    _subscription: Subscription,
}

type RecognizedPages = Vec<(usize, Vec<PlacedWord>)>;

#[derive(Default)]
pub(super) struct Searchable {
    job: Option<Job>,
    range: Option<RangeInput>,
    reviews: HashMap<DocId, Review>,
    /// The last known answer for a page whose text is being re-read, so the
    /// banner does not vanish and shift the page while the cache refills.
    scan_seen: std::cell::Cell<Option<(DocId, usize, bool)>>,
    #[cfg(target_os = "macos")]
    warm_up_checked: std::cell::Cell<Option<(DocId, u64, usize)>>,
}

impl Searchable {
    pub(super) fn close(&mut self, id: DocId) {
        self.reviews.remove(&id);
        if self.range.as_ref().is_some_and(|range| range.id == id) {
            self.range = None;
        }
        if let Some(job) = self.job.as_mut().filter(|job| job.id == id) {
            job.cancel.cancel();
        }
    }

    fn cancel(&mut self) {
        if let Some(job) = &mut self.job {
            job.cancel.cancel();
        }
    }
}

impl Workspace {
    pub(super) fn searchable_bindings(root: Div, cx: &Context<Self>) -> Div {
        root.on_command(cx.listener(|workspace, _: &MakeSearchable, window, cx| {
            workspace.open_ocr_range(window, cx);
        }))
    }

    fn ocr_document(&self) -> Option<&pdfcraft_engine::Document> {
        if self.window_state.ribbon == Ribbon::Organize {
            return None;
        }
        self.session
            .get(self.active?)
            .filter(|doc| doc.allows_modification() && !doc.info.pages.is_empty())
    }

    fn scan_target(&self) -> Option<(DocId, usize)> {
        let doc = self.ocr_document()?;
        Some((doc.id, self.visible_scan(doc)?))
    }

    fn visible_scan(&self, doc: &pdfcraft_engine::Document) -> Option<usize> {
        let page = self.current_page()?;
        let seen = &self.searchable.scan_seen;
        let scan = match self.page_cache.current_text(doc, page) {
            Some(text) => {
                let scan =
                    !text.truncated && text.glyphs.iter().all(|glyph| glyph.text.trim().is_empty());
                seen.set(Some((doc.id, page, scan)));
                scan
            }
            None => matches!(seen.get(), Some((id, p, true)) if id == doc.id && p == page),
        };
        scan.then_some(page)
    }

    pub(super) fn can_make_searchable(&self) -> bool {
        self.searchable.job.is_none() && self.ocr_document().is_some()
    }

    fn open_ocr_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_make_searchable() {
            return;
        }
        let doc = self.ocr_document().expect("available OCR document");
        let (id, generation) = (doc.id, doc.edit_generation());
        let default_language = if cfg!(target_os = "windows") {
            doc.initial_view().language.unwrap_or_default()
        } else {
            String::new()
        };
        let page = (self.current_page().unwrap_or(0) + 1).to_string();
        let pages = cx.new(|cx| InputState::new(window, cx).default_value(page));
        let language = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(default_language)
                .placeholder(tr("pdf-ocr-default-language"))
        });
        let subscription = cx.subscribe_in(&pages, window, |workspace, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                workspace.confirm_ocr_range(window, cx);
            }
        });
        pages.read(cx).focus_handle(cx).focus(window, cx);
        self.searchable.range = Some(RangeInput {
            id,
            generation,
            pages,
            language,
            _subscription: subscription,
        });
        self.status = None;
        cx.notify();
    }

    fn confirm_ocr_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(doc), Some(range)) = (self.ocr_document(), &self.searchable.range) else {
            return;
        };
        if (range.id, range.generation) != (doc.id, doc.edit_generation()) {
            return;
        }
        let query = range.pages.read(cx).value();
        let Ok(mut pages) = select_pages(
            doc.info.pages.len(),
            Some(&query.replace('–', "-")),
            &[],
            Subset::All,
            false,
        ) else {
            self.status = Some(tr("pdf-ocr-invalid-range"));
            cx.notify();
            return;
        };
        pages.sort_unstable();
        pages.dedup();
        let id = doc.id;
        let language = range.language.read(cx).value();
        self.start_ocr(id, pages, Some(&language), cx);
        self.focus_reader(window, cx);
    }

    fn make_searchable(&mut self, cx: &mut Context<Self>) {
        if let Some((id, page)) = self.scan_target() {
            self.start_ocr(id, vec![page], None, cx);
        }
    }

    fn start_ocr(
        &mut self,
        id: DocId,
        pages: Vec<usize>,
        language: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.searchable.job.is_some() {
            return;
        }
        let Some(mut scan) = Scan::new(&self.session, id, &pages) else {
            return;
        };
        let language = match language.map(str::trim) {
            Some("") => None,
            Some(language) => Some(language.to_owned()),
            None => scan.language.take(),
        };
        let generation = self.session.get(id).expect("open scan").edit_generation();
        let cancel = Cancellation::default();
        self.searchable.job = Some(Job {
            id,
            generation,
            page: pages[0],
            index: 0,
            total: pages.len(),
            stage: Stage::Raster,
            cancel: cancel.clone(),
        });
        self.searchable.range = None;
        self.status = None;
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let (pages, mut steps) = cx
                .background_executor()
                .spawn({
                    let cancel = cancel.clone();
                    async move {
                        scan.skip_text_only_pages(&cancel);
                        let pages = scan.job.pages.clone();
                        (pages, scan.job.steps())
                    }
                })
                .await;
            let total = pages.len();
            let mut recognized = Vec::new();
            for (index, page) in pages.into_iter().enumerate() {
                let current = entity.update(cx, |workspace, cx| {
                    workspace.ocr_progress(page, index, total, Stage::Raster, cx)
                });
                if !current.unwrap_or(false) {
                    break;
                }
                let (next, raster) = cx
                    .background_executor()
                    .spawn(async move {
                        let raster = steps.next_page();
                        (steps, raster)
                    })
                    .await;
                steps = next;
                let Ok(Some(deadline)) = entity.update(cx, |workspace, cx| {
                    workspace
                        .ocr_progress(page, index, total, Stage::Recognize, cx)
                        .then(|| Self::ocr_deadline(cx))
                }) else {
                    break;
                };
                let words = match raster {
                    Some(Ok(shot)) => {
                        let language = language.clone();
                        let cancel = cancel.clone();
                        let (progress, updates) = async_channel::unbounded();
                        let read = cx.background_executor().spawn(async move {
                            ocr::read(shot, language.as_deref(), &cancel, Some(&progress)).await
                        });
                        futures_lite::future::or(read, async {
                            while let Ok(update) = updates.recv().await {
                                let stage = match update {
                                    Progress::Preparing => Stage::PrepareRecognition,
                                    Progress::Recognizing => Stage::Recognize,
                                    Progress::Finished => break,
                                };
                                let _ = entity.update(cx, |workspace, cx| {
                                    workspace.ocr_progress(page, index, total, stage, cx)
                                });
                            }
                            std::future::pending().await
                        })
                        .await
                    }
                    Some(Err(page)) => Err(Error::Platform(page.skipped.unwrap_or_default())),
                    None => break,
                };
                drop(deadline);
                match words {
                    Ok(words) if !words.is_empty() => recognized.push((page, words)),
                    Ok(_) => {}
                    Err(error) => {
                        let _ =
                            entity.update(cx, |workspace, cx| workspace.finish_ocr(Err(error), cx));
                        return;
                    }
                }
            }
            let _ = entity.update(cx, |workspace, cx| workspace.finish_ocr(Ok(recognized), cx));
        })
        .detach();
    }

    fn ocr_deadline(cx: &Context<Self>) -> Task<()> {
        let timer = cx.background_executor().timer(RECOGNITION_TIMEOUT);
        cx.spawn(async move |entity, cx| {
            timer.await;
            let _ = entity.update(cx, |workspace, cx| {
                if workspace.ocr_is_current() {
                    workspace.searchable.cancel();
                    let mut args = FluentArgs::new();
                    args.set("seconds", RECOGNITION_TIMEOUT.as_secs());
                    workspace.report_diagnostic(Diagnostic::new(
                        key("pdf-ocr-timeout"),
                        FluentArgs::new(),
                        tr_args("pdf-ocr-timeout-detail", &args),
                    ));
                    cx.notify();
                }
            });
        })
    }

    fn ocr_progress(
        &mut self,
        page: usize,
        index: usize,
        total: usize,
        stage: Stage,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.ocr_is_current() {
            return false;
        }
        let job = self.searchable.job.as_mut().expect("current OCR job");
        job.page = page;
        job.index = index;
        job.total = total;
        job.stage = stage;
        cx.notify();
        true
    }

    fn ocr_is_current(&self) -> bool {
        self.searchable.job.as_ref().is_some_and(|job| {
            !job.cancel.is_cancelled()
                && self
                    .session
                    .get(job.id)
                    .is_some_and(|doc| doc.edit_generation() == job.generation)
        })
    }

    fn finish_ocr(&mut self, result: Result<RecognizedPages, Error>, cx: &mut Context<Self>) {
        let current = self.ocr_is_current();
        let job = self.searchable.job.take().expect("OCR job completes once");
        cx.notify();
        if !current {
            return;
        }
        let pages = match result {
            Ok(pages) if !pages.is_empty() => pages,
            Ok(_) | Err(Error::Empty) => {
                self.status = Some(tr("pdf-ocr-empty"));
                return;
            }
            Err(Error::Platform(detail)) => {
                self.report_diagnostic(Diagnostic::new(
                    key("pdf-ocr-error"),
                    FluentArgs::new(),
                    detail,
                ));
                return;
            }
            Err(Error::Language(tag)) => {
                let mut args = FluentArgs::new();
                args.set("language", tag);
                self.status = Some(tr_args("pdf-ocr-language", &args));
                return;
            }
            Err(Error::Cancelled) => {
                self.status = Some(tr("pdf-ocr-cancelled"));
                return;
            }
        };
        let reviews: HashMap<_, Vec<_>> = pages
            .iter()
            .filter_map(|(page, words)| {
                let uncertain: Vec<_> = words
                    .iter()
                    .filter(|word| {
                        word.confidence
                            .is_some_and(|score| low_confidence(score, 60.))
                    })
                    .cloned()
                    .collect();
                (!uncertain.is_empty()).then_some((*page, uncertain))
            })
            .collect();
        let current_page = self
            .documents
            .get_id(job.id)
            .and_then(|tab| tab.reader.current())
            .unwrap_or(job.page);
        if self.apply_edit(job.id, ocr::searchable_layer(pages), current_page, cx) {
            self.searchable.reviews.remove(&job.id);
            if !reviews.is_empty() {
                let generation = self
                    .session
                    .get(job.id)
                    .expect("edited scan")
                    .edit_generation();
                self.searchable.reviews.insert(
                    job.id,
                    Review {
                        generation,
                        pages: reviews,
                    },
                );
            }
        }
    }

    fn jump_to_ocr_word(
        &mut self,
        rect: [f32; 4],
        page: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.active else { return };
        let Some(doc) = self.session.get(id) else {
            return;
        };
        let glyphs = self
            .page_cache
            .current_text(doc, page)
            .map(|text| text.glyphs_in(rect));
        self.set_tool(Tool::Select);
        let Some(tab) = self.documents.get_id(id) else {
            return;
        };
        let [left, top, right, bottom] = rect;
        tab.reader
            .reveal(page, [(left + right) / 2., (top + bottom) / 2.]);
        if let Some(glyphs) = glyphs
            && let (Some(&first), Some(&last)) = (glyphs.first(), glyphs.last())
        {
            tab.reader.select_text(TextSelection::new(
                TextPoint { page, glyph: first },
                TextPoint { page, glyph: last },
            ));
        }
        self.focus_reader(window, cx);
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    fn warm_first_scan(&self, doc: &pdfcraft_engine::Document, page: usize, cx: &Context<Self>) {
        if !(doc.allows_copying() || doc.allows_modification())
            || self.page_cache.current_text(doc, page).is_none()
        {
            return;
        }
        let candidate = (doc.id, doc.edit_generation(), page);
        if self.searchable.warm_up_checked.replace(Some(candidate)) == Some(candidate) {
            return;
        }
        if let Some(scan) = Scan::warm_up_job(&self.session, doc.id, page) {
            // Vision can spend a minute compiling its model under load. Start
            // when the scan is visible and cache the actual page reading.
            cx.background_executor()
                .spawn(async move {
                    let _ = scan.warm_up().await;
                })
                .detach();
        }
    }

    pub(super) fn scan_bar(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        if self.window_state.ribbon == Ribbon::Organize {
            return None;
        }
        let id = self.active?;
        let doc = self.session.get(id)?;
        let progress = self
            .searchable
            .job
            .as_ref()
            .filter(|job| job.id == id)
            .filter(|_| self.ocr_is_current())
            .map(|job| (job, job.stage));
        let bar = || banner(p).text_size(metrics::text_small(cx));
        if let Some((job, stage)) = progress {
            let mut args = FluentArgs::new();
            args.set("page", job.page + 1);
            args.set("index", job.index + 1);
            args.set("total", job.total);
            let label = match stage {
                Stage::Raster => tr_args("pdf-ocr-preparing", &args),
                Stage::PrepareRecognition => tr("pdf-ocr-preparing-recognition"),
                Stage::Recognize => tr_args("pdf-ocr-recognizing", &args),
            };
            return Some(
                bar()
                    .id("pdf-ocr-progress")
                    .test_support()
                    .child(
                        div()
                            .id("pdf-ocr-progress-status")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(label.clone())
                            .aria_value(label.clone())
                            .a11y_synthetic_children(|tree| {
                                tree.parent_node().set_live(accesskit::Live::Polite);
                            })
                            .child(label),
                    )
                    .child(
                        button("pdf-ocr-cancel", p, cx)
                            .label_text(tr("cancel"), cx)
                            .on_click(cx.listener(|workspace, _, _, cx| {
                                workspace.searchable.cancel();
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some(range) = &self.searchable.range
            && (range.id, range.generation) == (id, doc.edit_generation())
        {
            return Some(
                bar()
                    .id("pdf-ocr-range")
                    .test_support()
                    .on_key_down(cx.listener(|workspace, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            workspace.searchable.range = None;
                            workspace.focus_reader(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(div().child(tr("pdf-ocr-pages")))
                    .child(
                        div()
                            .w(px(100.))
                            .child(Input::new(&range.pages).aria_label(tr("pdf-ocr-pages"))),
                    )
                    .child(div().child(tr("pdf-ocr-language-label")))
                    .child(div().w(px(110.)).child(
                        Input::new(&range.language).aria_label(tr("pdf-ocr-language-label")),
                    ))
                    .child(
                        button("pdf-ocr-run", p, cx)
                            .label_text(tr("pdf-make-searchable"), cx)
                            .on_click(cx.listener(|workspace, _, window, cx| {
                                workspace.confirm_ocr_range(window, cx);
                            })),
                    )
                    .child(
                        button("pdf-ocr-close-range", p, cx)
                            .label_text(tr("cancel"), cx)
                            .on_click(cx.listener(|workspace, _, window, cx| {
                                workspace.searchable.range = None;
                                workspace.focus_reader(window, cx);
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        let scan = self.visible_scan(doc);
        #[cfg(target_os = "macos")]
        if let Some(page) = scan {
            self.warm_first_scan(doc, page, cx);
        }
        if scan.is_some() && doc.allows_modification() {
            return Some(
                bar()
                    .id("pdf-ocr-banner")
                    .test_support()
                    .child(div().text_color(p.muted).child(tr("pdf-ocr-scan")))
                    .child(
                        button("pdf-ocr-start", p, cx)
                            .label_text(tr("pdf-make-searchable"), cx)
                            .disabled(self.searchable.job.is_some())
                            .on_click(
                                cx.listener(|workspace, _, _, cx| workspace.make_searchable(cx)),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let review = self
            .searchable
            .reviews
            .get(&id)
            .filter(|review| review.generation == doc.edit_generation())?;
        let page = self.current_page()?;
        let words = review.pages.get(&page)?;
        let info = &doc.info.pages[page];
        Some(
            bar()
                .id("pdf-ocr-review")
                .test_support()
                .child(div().flex_shrink_0().child(tr("pdf-ocr-review")))
                .child(
                    div()
                        .id("pdf-ocr-words")
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .gap(metrics::S4)
                        .overflow_x_scroll()
                        .children(words.iter().enumerate().map(|(index, word)| {
                            let rect = word_bounds(info, word);
                            button(("pdf-ocr-word", index), p, cx)
                                .label_text(SharedString::from(word.text.clone()), cx)
                                .flex_shrink_0()
                                .on_click(cx.listener(move |workspace, _, window, cx| {
                                    workspace.jump_to_ocr_word(rect, page, window, cx)
                                }))
                        })),
                )
                .into_any_element(),
        )
    }
}

fn word_bounds(info: &PageInfo, word: &PlacedWord) -> [f32; 4] {
    let [x, y] = word.origin;
    let [dx, dy] = word.across;
    let [ux, uy] = word.up;
    [
        (x, y),
        (x + dx, y + dy),
        (x + ux, y + uy),
        (x + dx + ux, y + dy + uy),
    ]
    .into_iter()
    .map(|(x, y)| info.user_to_view(x as f32, y as f32))
    .fold(
        [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ],
        |bounds, [x, y]| {
            [
                bounds[0].min(x),
                bounds[1].min(y),
                bounds[2].max(x),
                bounds[3].max(y),
            ]
        },
    )
}

#[cfg(all(target_os = "macos", feature = "layout-capture"))]
impl Workspace {
    pub(crate) fn stage_ocr_capture(
        &mut self,
        mode: &str,
        started: &mut bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if mode == "ocr-banner" {
            return self.scan_target().is_some();
        }
        if !*started {
            if self.scan_target().is_none() {
                return false;
            }
            self.make_searchable(cx);
            *started = true;
            return mode == "ocr-progress";
        }
        let Some(id) = self.active else { return false };
        let Some(doc) = self.session.get(id).filter(|doc| doc.dirty) else {
            return false;
        };
        let Some(page) = self.current_page() else {
            return false;
        };
        let Some((first, last)) = self
            .page_cache
            .current_text(doc, page)
            .and_then(|text| text.line_at(0))
        else {
            return false;
        };
        self.set_tool(Tool::Select);
        self.documents
            .get_id(id)
            .expect("open scan")
            .reader
            .select_text(TextSelection::new(
                TextPoint { page, glyph: first },
                TextPoint { page, glyph: last },
            ));
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::{AppContext as _, TestAppContext, WindowOptions, test::TestWindowExt};
    use pdfcraft_engine::ocr::PlacedWord;
    use pdfcraft_render::PageText;

    use super::{Error, Job, RECOGNITION_TIMEOUT, Stage, Workspace, tr};

    #[gpui_kit::test]
    fn range_command_validates_pages_and_starts_a_cancellable_job(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Exhibit.pdf");
        let original = pdfcraft_engine::Session::new()
            .create_blank(360., 480., 3)
            .unwrap();
        std::fs::write(&path, original.as_slice()).unwrap();
        let workspace = super::super::tests::open(cx);
        cx.update_window(cx.windows()[0], |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_path(path, cx);
                workspace.open_ocr_range(window, cx);
                let pages = workspace.searchable.range.as_ref().unwrap().pages.clone();
                pages.update(cx, |pages, cx| pages.set_value("2-4", window, cx));
            });
            window.render_frame(cx);
            assert!(window.try_find("pdf-ocr-range").is_some());
            window.click("pdf-ocr-run", cx);
            let state = workspace.read(cx);
            assert_eq!(state.status, Some(tr("pdf-ocr-invalid-range")));
            assert!(state.searchable.job.is_none());
            let pages = state.searchable.range.as_ref().unwrap().pages.clone();
            pages.update(cx, |pages, cx| pages.set_value("2-3", window, cx));
            window.click("pdf-ocr-run", cx);
            let job = workspace.read(cx).searchable.job.as_ref().unwrap();
            assert_eq!((job.page, job.total), (1, 2));
            assert!(window.try_find("pdf-ocr-progress").is_some());
            window.click("pdf-ocr-cancel", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.read(|cx| {
            let workspace = workspace.read(cx);
            let id = workspace.active.unwrap();
            assert!(workspace.searchable.job.is_none());
            assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
            assert_eq!(workspace.session.get(id).unwrap().undo_depth(), 0);
        });
    }

    #[gpui_kit::test]
    fn cancel_discards_a_late_ocr_result(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Scan.pdf");
        let opened = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::settings::initialize(directory.path(), cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
        });
        let (window, workspace) = cx.foreground_executor().block_test(opened).unwrap();
        let (window, workspace, original) = cx.update(|cx| {
            let original = workspace.update(cx, |workspace, cx| {
                let bytes = workspace.session.create_blank(360., 480., 2).unwrap();
                std::fs::write(&path, bytes.as_slice()).unwrap();
                workspace.open_path(path.clone(), cx);
                bytes
            });
            (window, workspace, original)
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            workspace.update(cx, |workspace, cx| {
                workspace
                    .page_cache
                    .set_test_text(0, PageText::default().into());
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("pdf-ocr-banner").is_some());
            // While the page text is re-read the banner keeps its place, so
            // the page does not shift under the pointer.
            workspace.update(cx, |workspace, cx| {
                workspace.page_cache.forget_test_text(0);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("pdf-ocr-banner").is_some());
            workspace.update(cx, |workspace, cx| {
                workspace
                    .page_cache
                    .set_test_text(0, PageText::default().into());
                cx.notify();
            });
            // Deliver the result after cancelling during recognition preparation.
            workspace.update(cx, |workspace, cx| {
                let id = workspace.active.unwrap();
                let generation = workspace.session.get(id).unwrap().edit_generation();
                workspace.searchable.job = Some(Job {
                    id,
                    page: 1,
                    index: 1,
                    total: 2,
                    generation,
                    stage: Stage::PrepareRecognition,
                    cancel: Default::default(),
                });
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("pdf-ocr-progress").is_some());
            assert_eq!(
                window.find("pdf-ocr-progress-status").label(),
                Some(tr("pdf-ocr-preparing-recognition").as_ref())
            );
            window.click("pdf-ocr-cancel", cx);
            workspace.update(cx, |workspace, cx| {
                let id = workspace.active.unwrap();
                assert!(!workspace.ocr_is_current());
                workspace.finish_ocr(
                    Ok((0..2)
                        .map(|page| {
                            (
                                page,
                                vec![PlacedWord {
                                    text: "Abandoned".into(),
                                    origin: [36., 400.],
                                    across: [80., 0.],
                                    up: [0., 12.],
                                    confidence: Some(40.),
                                    source: "test".into(),
                                }],
                            )
                        })
                        .collect()),
                    cx,
                );
                let doc = workspace.session.get(id).unwrap();
                assert!(!doc.dirty);
                assert!(doc.undo_label().is_none());
                assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
                assert!(workspace.searchable.reviews.is_empty());
            });
            window.render_frame(cx);
            assert!(window.try_find("pdf-ocr-progress").is_none());
            assert!(window.try_find("pdf-ocr-banner").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn recognition_timeout_ends_progress_and_rejects_late_results(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Scan.pdf");
        let original = pdfcraft_engine::Session::new()
            .create_blank(360., 480., 1)
            .unwrap();
        std::fs::write(&path, original.as_slice()).unwrap();
        let workspace = super::super::tests::open(cx);
        let _deadline = cx.update(|cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_path(path, cx);
                let id = workspace.active.unwrap();
                workspace.searchable.job = Some(Job {
                    id,
                    generation: workspace.session.get(id).unwrap().edit_generation(),
                    page: 0,
                    index: 0,
                    total: 1,
                    stage: Stage::Recognize,
                    cancel: Default::default(),
                });
                Workspace::ocr_deadline(cx)
            })
        });
        cx.run_until_parked();
        let last_second = Duration::from_secs(1);
        cx.executor()
            .advance_clock(RECOGNITION_TIMEOUT - last_second);
        cx.run_until_parked();
        cx.read(|cx| assert!(workspace.read(cx).ocr_is_current()));

        cx.executor().advance_clock(last_second);
        cx.run_until_parked();
        cx.update(|cx| {
            workspace.update(cx, |workspace, cx| {
                assert!(!workspace.ocr_is_current());
                assert!(!workspace.can_make_searchable());
                assert_eq!(workspace.status, Some(tr("pdf-ocr-timeout")));
                assert!(workspace.status_diagnostic().is_some());
                workspace.finish_ocr(Err(Error::Empty), cx);
                assert!(workspace.can_make_searchable());
                assert_eq!(workspace.status, Some(tr("pdf-ocr-timeout")));
                let id = workspace.active.unwrap();
                assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
                assert_eq!(workspace.session.get(id).unwrap().undo_depth(), 0);
            });
        });
    }
}
