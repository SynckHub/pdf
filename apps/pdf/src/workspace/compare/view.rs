use std::ops::Range;

use gpui_kit::{
    base::ElementExt as _,
    component::{Disableable as _, Selectable as _},
};
use pdfcraft_engine::Document as Pdf;
use shell::PageScrollbar;

use super::{
    model::{ChangeKind, PagePair},
    *,
};

const PAD: Pixels = metrics::S16;
const PAGE_LABEL: Pixels = px(25.);

pub(super) struct Canvas {
    scroll: PageScrollbar<ScrollHandle>,
    cache: [PageCache; 2],
    width: Pixels,
    rows: Vec<Placement>,
    height: Pixels,
    reveal: Option<(usize, [Option<f32>; 2])>,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            scroll: PageScrollbar::new(ScrollHandle::new()),
            cache: Default::default(),
            width: Pixels::ZERO,
            rows: Vec::new(),
            height: Pixels::ZERO,
            reveal: None,
        }
    }
}

struct Placement {
    top: Pixels,
    bottom: Pixels,
    sizes: [Option<Size<Pixels>>; 2],
    scale: f32,
}

impl Canvas {
    pub(super) fn release(&mut self, session: &Session, window: &mut Window) {
        for cache in &mut self.cache {
            cache.select(None, session, window);
        }
    }

    pub(super) fn reveal(&mut self, change: &Change) {
        self.reveal = Some((
            change.row,
            [0, 1].map(|i| {
                change.sides[i]
                    .marks
                    .iter()
                    .find(|mark| mark.row == change.row)
                    .map(|mark| mark.rect[1])
            }),
        ));
    }

    fn layout(&mut self, width: Pixels, rows: &[PagePair], docs: [&Pdf; 2]) {
        self.width = width;
        let pane = width / 2.;
        let mut top = PAD;
        self.rows = rows
            .iter()
            .map(|pair| {
                let pages = [0, 1].map(|side| pair[side].map(|page| &docs[side].info.pages[page]));
                let widest = pages
                    .iter()
                    .flatten()
                    .map(|page| page.width)
                    .fold(1., f32::max);
                let scale = (f32::from((pane - PAD * 2.).max(px(1.))) / widest).min(96. / 72.);
                let sizes = pages.map(|page| {
                    page.map(|page| size(px(page.width * scale), px(page.height * scale)))
                });
                let height = sizes
                    .iter()
                    .flatten()
                    .map(|size| size.height)
                    .max()
                    .unwrap_or(px(1.));
                let bottom = top + PAGE_LABEL + height;
                let placement = Placement {
                    top,
                    bottom,
                    sizes,
                    scale,
                };
                top = bottom + PAD;
                placement
            })
            .collect();
        self.height = top;
    }

    fn visible(&self, top: Pixels, height: Pixels) -> Range<usize> {
        let start = self.rows.partition_point(|row| row.bottom <= top);
        let end = self.rows.partition_point(|row| row.top < top + height);
        start..end
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn ready_for_capture(&self) -> bool {
        self.cache.iter().all(PageCache::ready_for_capture)
    }

    fn render(
        &mut self,
        tab: usize,
        ready: &Ready,
        p: Palette,
        window: &mut Window,
        cx: &Context<Workspace>,
    ) -> impl IntoElement {
        let docs = ready
            .ids
            .map(|id| ready.session.get(id).expect("comparison source"));
        let rows = &ready.rows;
        let scroll = self.scroll.handle().clone();
        let viewport = scroll.bounds();
        let width = viewport.size.width;
        if width != self.width || self.rows.len() != rows.len() {
            self.layout(width, rows, docs);
        }
        let max_scroll = (self.height - viewport.size.height).max(Pixels::ZERO);
        if width > Pixels::ZERO
            && let Some((index, at)) = self.reveal.take()
            && let Some(row) = self.rows.get(index)
        {
            let target = [0, 1]
                .into_iter()
                .filter_map(|side| Some(row.top + PAGE_LABEL + row.sizes[side]?.height * at[side]?))
                .min();
            let top = target.map_or(row.top, |at| at - PAD * 2.);
            scroll.set_offset(point(Pixels::ZERO, -top.clamp(Pixels::ZERO, max_scroll)));
        }
        let offset = scroll.offset();
        let y = (-offset.y).clamp(Pixels::ZERO, max_scroll);
        let visible = if width > Pixels::ZERO {
            self.visible(y, viewport.size.height)
        } else {
            0..0
        };
        let pane = width / 2.;
        let columns = [0, 1].map(|side| {
            let cache = &mut self.cache[side];
            let doc = docs[side];
            cache.select(Some(doc.id), &ready.session, window);
            let left = pane * side as f32;
            let pages: Vec<_> = visible
                .clone()
                .filter_map(|i| {
                    let row = &self.rows[i];
                    let size = row.sizes[side]?;
                    let bounds = Bounds::new(
                        point(left + (pane - size.width) / 2., row.top + PAGE_LABEL),
                        size,
                    );
                    Some((rows[i][side]?, bounds, row.scale))
                })
                .collect();
            let view = Bounds::new(point(Pixels::ZERO, y), viewport.size);
            let frames = cache.compare_frames(doc, &pages, view, window, cx);
            let mut frames = pages.into_iter().zip(frames);
            visible
                .clone()
                .map(|i| {
                    let row = &self.rows[i];
                    let structural = rows[i][1 - side].is_none();
                    let (label, family) = if let Some(page) = rows[i][side] {
                        let mut args = FluentArgs::new();
                        args.set("page", page + 1);
                        let family =
                            structural.then_some([CommandFamily::Red, CommandFamily::Green][side]);
                        let label = match (structural, side) {
                            (true, 0) => tr_args("compare-removed-page-number", &args),
                            (true, _) => tr_args("compare-added-page-number", &args),
                            _ => tr_args("page-number", &args),
                        };
                        (label, family)
                    } else {
                        (tr("compare-no-corresponding-page"), None)
                    };
                    let header = div()
                        .h(PAGE_LABEL)
                        .text_size(metrics::text_small(cx))
                        .text_color(family.map_or(p.muted, |family| family.color(p)))
                        .child(label);
                    let column = div()
                        .absolute()
                        .left(left)
                        .top(row.top)
                        .w(pane)
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(header);
                    let Some(_) = rows[i][side] else {
                        return column.child(
                            div()
                                .w((pane - PAD * 2.).max(px(1.)))
                                .h((row.bottom - row.top - PAGE_LABEL).max(px(1.)))
                                .border_1()
                                .border_dashed()
                                .border_color(p.border),
                        );
                    };
                    let ((page, bounds, _), bitmap) =
                        frames.next().expect("visible comparison frame");
                    let paper = div()
                        .id((["compare-old-page", "compare-new-page"][side], page))
                        .test_support()
                        .relative()
                        .flex_shrink_0()
                        .w(bounds.size.width)
                        .h(bounds.size.height)
                        .bg(white())
                        .shadow_sm()
                        .overflow_hidden()
                        .children(bitmap);
                    let paper =
                        paper.children(ready.marks[side][i].iter().filter_map(|&(index, rect)| {
                            mark(
                                rect,
                                bounds.size,
                                ready.shown[index].kind,
                                side,
                                ready.selected == Some(index),
                            )
                        }));
                    column.child(if structural {
                        paper
                            .border_2()
                            .border_color(family.expect("added or removed page").color(p))
                    } else {
                        paper
                    })
                })
                .collect::<Vec<_>>()
        });

        div()
            .id(("comparison-surface", tab))
            .test_support()
            .relative()
            .flex_1()
            .min_h(Pixels::ZERO)
            .w_full()
            .bg(p.surround)
            .child(
                div()
                    .id(("comparison-scroll", tab))
                    .absolute()
                    .inset(Pixels::ZERO)
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(self.height.max(viewport.size.height))
                            .children(columns.into_iter().flatten()),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(pane)
                    .top(Pixels::ZERO)
                    .h_full()
                    .w(metrics::SEPARATOR)
                    .bg(p.border),
            )
            .child(self.scroll.overlay())
            .on_prepaint(move |_, window, _| {
                if viewport != scroll.bounds() || offset != scroll.offset() {
                    window.request_animation_frame();
                }
            })
    }
}

fn mark(
    rect: model::Rect,
    size: Size<Pixels>,
    kind: ChangeKind,
    side: usize,
    active: bool,
) -> Option<Div> {
    let [l, t, r, b] = rect.map(|value| value.clamp(0., 1.));
    if !(l < r && t < b) {
        return None;
    }
    let ink = kind
        .color(side)
        .color(Palette::new(false, Default::default()));
    let mark = div()
        .absolute()
        .left(size.width * l)
        .top(size.height * t)
        .w(size.width * (r - l))
        .h(size.height * (b - t));
    Some(if active {
        mark.bg(ink.opacity(0.35)).border_1().border_color(ink)
    } else if kind == ChangeKind::Appearance {
        mark.border_1().border_color(ink.opacity(0.7))
    } else {
        mark.bg(ink.opacity(0.25))
    })
}

impl CompareTabs {
    pub(in crate::workspace) fn render(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &Context<Workspace>,
    ) -> Option<AnyElement> {
        let tab = self.active_mut()?;
        let heading = div()
            .flex()
            .w_full()
            .flex_shrink_0()
            .border_b(metrics::SEPARATOR)
            .border_color(p.border)
            .children([0, 1].map(|side| {
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .px(PAD)
                    .py(metrics::S8)
                    .when(side == 1, |column| {
                        column.border_l(metrics::SEPARATOR).border_color(p.border)
                    })
                    .child(
                        div()
                            .text_size(metrics::text_small(cx))
                            .text_color(p.muted)
                            .child(version_label(side)),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(file_name(&tab.paths[side])),
                    )
            }));
        let surface = match &tab.state {
            State::Loading { preparing } => {
                let label = if *preparing {
                    tr("pdf-ocr-preparing-recognition")
                } else {
                    tr("compare-loading")
                };
                message(label.clone(), p, cx)
                    .id("compare-load-status")
                    .role(Role::Status)
                    .aria_label(label)
                    .a11y_synthetic_children(|tree| {
                        tree.parent_node().set_live(accesskit::Live::Polite);
                    })
                    .into_any_element()
            }
            State::Failed(error) => message(error.summary(), p, cx)
                .gap(metrics::S8)
                .children(match error {
                    Failure::Ocr(diagnostic) => {
                        diagnostic.details_button("compare-ocr-details", p, cx)
                    }
                    Failure::Message(_) => None,
                })
                .into_any_element(),
            State::Ready(ready) => tab
                .canvas
                .render(tab.id, ready, p, window, cx)
                .into_any_element(),
        };
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.ribbon)
            .text_color(p.ink)
            .child(toolbar(tab, p, cx))
            .child(heading)
            .child(surface);
        Some(content.into_any_element())
    }

    pub(in crate::workspace) fn changes_panel(
        &self,
        p: Palette,
        cx: &Context<Workspace>,
    ) -> AnyElement {
        let tab = self.tabs.iter().find(|tab| Some(tab.id) == self.active);
        match tab.map(|tab| (tab, &tab.state)) {
            Some((tab, State::Ready(ready))) => tab.change_list(ready, p, cx).into_any_element(),
            _ => div().into_any_element(),
        }
    }
}

fn toolbar(tab: &ComparisonTab, p: Palette, cx: &Context<Workspace>) -> impl IntoElement {
    let id = tab.id;
    let ready = if let State::Ready(ready) = &tab.state {
        Some(ready)
    } else {
        None
    };
    let loading_images = ready.is_some_and(|ready| matches!(ready.visual, Visual::Loading));
    let images = ready.is_some_and(|ready| {
        matches!(
            ready.visual,
            Visual::Loading | Visual::Ready { visible: true, .. }
        )
    });
    let enabled = ready.is_some_and(|ready| !ready.shown.is_empty());
    let icon_button = |label, glyph, action| {
        command_control(label, action, p, cx)
            .size(metrics::control_small(cx))
            .p(Pixels::ZERO)
            .disabled(!enabled)
            .child(icon(glyph, metrics::ICON, p.ink))
    };
    div()
        .id("compare-toolbar")
        .test_support()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(metrics::S4)
        .px(PAD)
        .py(metrics::S4)
        .flex_shrink_0()
        .border_b(metrics::SEPARATOR)
        .border_color(p.border)
        .child(icon_button(
            key("compare-previous"),
            regular::ARROW_UP,
            Box::new(ComparePrevious) as Box<dyn Action>,
        ))
        .child(icon_button(
            key("compare-next"),
            regular::ARROW_DOWN,
            Box::new(CompareNext) as Box<dyn Action>,
        ))
        .children([false, true].map(|show| {
            let label = if show {
                tr("compare-text-images")
            } else {
                tr("compare-text-only")
            };
            button(("compare-mode", usize::from(show)), p, cx)
                .h(metrics::control_small(cx))
                .disabled(ready.is_none() || (loading_images && show))
                .selected(images == show)
                .label_text(label, cx)
                .on_click(
                    cx.listener(move |workspace, _, _, cx| workspace.compare_images(show, cx)),
                )
        }))
        .child(
            command_control("compare-export", Box::new(CompareExport), p, cx)
                .h(metrics::control_small(cx))
                .disabled(ready.is_none() || loading_images)
                .label_text(tr("compare-export"), cx),
        )
        .when(matches!(tab.state, State::Loading { .. }), |bar| {
            bar.child(
                button("compare-cancel", p, cx)
                    .h(metrics::control_small(cx))
                    .label_text(tr("cancel"), cx)
                    .on_click(cx.listener(move |workspace, _, window, cx| {
                        workspace.close_comparison(id, window, cx);
                    })),
            )
        })
        .when(loading_images, |bar| {
            bar.child(
                div()
                    .text_size(metrics::text_small(cx))
                    .text_color(p.muted)
                    .child(tr("compare-images-loading")),
            )
        })
        .when_some(
            ready.and_then(|ready| {
                if let Visual::Failed(error) = &ready.visual {
                    Some(error.clone())
                } else {
                    None
                }
            }),
            |bar, error| {
                bar.child(
                    div()
                        .text_size(metrics::text_small(cx))
                        .text_color(p.markup)
                        .child(error),
                )
            },
        )
}

fn version_label(side: usize) -> SharedString {
    if side == 0 {
        tr("compare-original")
    } else {
        tr("compare-revised")
    }
}

fn message(label: SharedString, p: Palette, cx: &App) -> Div {
    div()
        .flex_1()
        .flex()
        .justify_center()
        .items_center()
        .p(PAD)
        .bg(p.surround)
        .text_size(metrics::text(cx))
        .text_color(p.muted)
        .child(label)
}

fn count(number: usize) -> SharedString {
    let mut args = FluentArgs::new();
    args.set("count", number);
    tr_args("compare-count", &args)
}

fn page_location(change: &Change) -> SharedString {
    let mut args = FluentArgs::new();
    for (side, key) in ["old", "new"].into_iter().enumerate() {
        let label = match change.sides[side].pages {
            None => tr("compare-page-gap").to_string(),
            Some((first, last)) if first != last => {
                let mut range = FluentArgs::new();
                range.set("first", (first + 1).to_string());
                range.set("last", (last + 1).to_string());
                tr_args("compare-page-range", &range).to_string()
            }
            Some((page, _)) => (page + 1).to_string(),
        };
        args.set(key, label);
    }
    tr_args("compare-page-location", &args)
}

impl ComparisonTab {
    fn change_list(&self, ready: &Ready, p: Palette, cx: &Context<Workspace>) -> Div {
        let selected = ready.selected;
        let summary = count(ready.shown.len());
        let shown = ready.shown.clone();
        let workspace = cx.weak_entity();
        let items = uniform_list("compare-change-list", shown.len(), move |range, _, cx| {
            range
                .map(|index| {
                    let change = &shown[index];
                    let label = change.kind.label();
                    let pages = page_location(change);
                    let excerpts = change
                        .sides
                        .iter()
                        .enumerate()
                        .filter(|(_, side)| !side.text.is_empty());
                    let workspace = workspace.clone();
                    let mut args = FluentArgs::new();
                    args.set("kind", label.as_ref());
                    args.set("pages", pages.as_ref());
                    let row = button(("compare-change", index), p, cx)
                        .accessibility_label(tr_args("compare-change-label", &args))
                        .w_full()
                        .h(metrics::text_small(cx) * 5.5)
                        .px(metrics::PANEL_PAD)
                        .py(metrics::S4)
                        .justify_start()
                        .selected(selected == Some(index))
                        .when(selected == Some(index), |row| row.bg(p.selection))
                        .on_click(move |_, _, cx| {
                            let _ = workspace
                                .update(cx, |workspace, cx| workspace.compare_select(index, cx));
                        })
                        .child(
                            div()
                                .w_full()
                                .min_w(Pixels::ZERO)
                                .flex()
                                .flex_col()
                                .items_start()
                                .text_size(metrics::text_small(cx))
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                                .child(div().text_color(p.muted).child(pages))
                                .children(excerpts.map(|(side, excerpt)| {
                                    let end = excerpt
                                        .text
                                        .char_indices()
                                        .nth(128)
                                        .map_or(excerpt.text.len(), |(end, _)| end);
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_color(change.kind.color(side).color(p))
                                        .child(SharedString::from(excerpt.text[..end].to_owned()))
                                })),
                        );
                    div().px(metrics::S4).pb(metrics::S2).child(row)
                })
                .collect()
        })
        .track_scroll(self.list.handle())
        .flex_1()
        .min_h(Pixels::ZERO);
        div()
            .relative()
            .flex_1()
            .min_h(Pixels::ZERO)
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_shrink_0()
                    .px(metrics::PANEL_PAD)
                    .py(metrics::S8)
                    .text_size(metrics::text_small(cx))
                    .text_color(p.muted)
                    .child(summary),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .flex()
                    .flex_col()
                    .child(items)
                    .child(self.list.overlay()),
            )
    }
}

pub(super) fn report(paths: &[PathBuf; 2], changes: &[Arc<Change>]) -> String {
    let title = tr("compare-report");
    let mut text = format!("{title}\n\n");
    for (side, path) in paths.iter().enumerate() {
        let label = version_label(side);
        let name = file_name(path);
        let _ = writeln!(text, "{label}\n{name}");
    }
    let _ = writeln!(text, "\n{}\n", count(changes.len()));
    for change in changes {
        let _ = writeln!(text, "{} · {}", change.kind.label(), page_location(change));
        for (i, side) in change
            .sides
            .iter()
            .enumerate()
            .filter(|(_, side)| !side.text.is_empty())
        {
            let label = version_label(i);
            let _ = writeln!(text, "{label}\n{}", side.text);
        }
        text.push('\n');
    }
    text
}
