//! The pages of the files, to choose them by looking at them. For one new PDF,
//! the files are at the left and what is made of them at the right.

use std::{collections::BTreeMap, ops::Range};

use gpui_kit::base::ElementExt as _;
use pdfcraft_render::RenderRequest;

use super::{table::RowDrag, *};

/// The longest side of a page.
const SIDE: Pixels = px(116.);
/// The same with the files beside the new PDF.
const SMALL_SIDE: Pixels = px(88.);
const GAP: Pixels = metrics::S12;
const HEAD: Pixels = px(44.);
/// What is not in sight closes when more files than these are open.
const MOST_OPEN: usize = 6;

/// A file whose pages show, while they do.
#[derive(Default)]
pub(super) struct Preview {
    doc: Option<DocId>,
    is_opening: bool,
    cache: PageCache,
}

impl Preview {
    pub fn close(&mut self, session: &mut Session, window: &mut Window) {
        self.cache.select(None, session, window);
        if let Some(id) = self.doc.take() {
            session.close(id);
        }
        self.is_opening = false;
    }
}

/// Pages on their way to a place in the new PDF.
#[derive(Clone)]
struct PageDrag {
    pages: Vec<Place>,
    label: SharedString,
    palette: Palette,
}

impl Render for PageDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = self.label.clone();
        RowDrag {
            index: 0,
            label,
            palette: self.palette,
        }
        .chip(cx)
    }
}

struct Grid {
    side: Pixels,
    /// The name of a file above its pages.
    head: Pixels,
    columns: usize,
    row_height: Pixels,
    view: Range<Pixels>,
}

impl Grid {
    fn new(scroll: &ScrollHandle, side: Pixels, head: Pixels, cx: &App) -> Self {
        let bounds = scroll.bounds();
        let width = f32::from(bounds.size.width - metrics::S16 * 2.);
        let top = -scroll.offset().y;
        Self {
            side,
            head,
            columns: ((width / f32::from(side + GAP)) as usize).max(1),
            row_height: side + metrics::row(cx) + metrics::S4,
            view: top..top + bounds.size.height,
        }
    }

    fn height(&self, pages: usize) -> Pixels {
        self.head + self.row_height * pages.div_ceil(self.columns) as f32 + GAP
    }

    fn is_in_sight(&self, top: Pixels, pages: usize) -> bool {
        top < self.view.end && top + self.height(pages) > self.view.start
    }

    /// The pages in sight of a file that starts at `top`.
    fn visible(&self, top: Pixels, pages: usize) -> Range<usize> {
        let row = |y: Pixels| (f32::from(y - top - self.head) / f32::from(self.row_height)).max(0.);
        let first = row(self.view.start) as usize * self.columns;
        let end = row(self.view.end).ceil() as usize * self.columns;
        first.min(pages)..end.min(pages)
    }

    /// Where a page is, with room for its number below it.
    fn tile(&self, place: usize) -> Div {
        let (column, line) = (place % self.columns, place / self.columns);
        div()
            .absolute()
            .left((self.side + GAP) * column as f32)
            .top(self.head + self.row_height * line as f32)
            .w(self.side + GAP)
            .h(self.row_height)
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .gap(metrics::S4)
            .pb(metrics::S4)
            .rounded(metrics::RADIUS)
            .cursor_pointer()
    }
}

/// The files in sight, with the top of each and its pages, and the height of all.
struct Files {
    seen: Vec<(usize, Pixels, Range<usize>)>,
    height: Pixels,
}

fn page_id(name: &str, (key, page): Place) -> ElementId {
    ElementId::NamedInteger(format!("{name}-{key}").into(), page as u64)
}

impl Tools {
    fn side_of_pages(&self) -> Pixels {
        match self.arranges() {
            true => SMALL_SIDE,
            false => SIDE,
        }
    }

    fn grid(&self, cx: &App) -> Grid {
        Grid::new(self.pages.handle(), self.side_of_pages(), HEAD, cx)
    }

    fn made_grid(&self, cx: &App) -> Grid {
        Grid::new(self.made.handle(), SMALL_SIDE, metrics::S8, cx)
    }

    fn files_in_sight(&self, grid: &Grid) -> Files {
        let mut height = Pixels::ZERO;
        let mut seen = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            let count = row.count();
            if grid.is_in_sight(height, count) {
                seen.push((index, height, grid.visible(height, count)));
            }
            height += grid.height(count);
        }
        Files { seen, height }
    }

    /// The pages in sight on both sides, by the key of their file.
    fn in_sight(&self, order: &[Place], cx: &App) -> BTreeMap<usize, BTreeSet<usize>> {
        let mut pages: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for (index, _, visible) in self.files_in_sight(&self.grid(cx)).seen {
            pages
                .entry(self.rows[index].key)
                .or_default()
                .extend(visible);
        }
        if self.arranges() {
            let visible = self.made_grid(cx).visible(Pixels::ZERO, order.len());
            for (key, page) in &order[visible] {
                pages.entry(*key).or_default().insert(*page);
            }
        }
        if let Some(((key, page), _)) = self.large {
            pages.entry(key).or_default().insert(page);
        }
        pages
    }

    pub(super) fn page_groups(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &Context<Workspace>,
    ) -> Div {
        let order = match self.arranges() {
            true => self.sequence(cx),
            false => Vec::new(),
        };
        self.draw_pages(&order, window, cx);
        let grid = self.grid(cx);
        let files = self.files_in_sight(&grid);
        let used: BTreeSet<_> = order.iter().copied().collect();
        let groups: Vec<_> = files
            .seen
            .into_iter()
            .map(|(index, top, visible)| {
                self.group(index, &grid, visible, &used, p, window, cx)
                    .absolute()
                    .top(top)
                    .left(Pixels::ZERO)
                    .w_full()
                    .h(grid.height(self.rows[index].count()))
                    .into_any_element()
            })
            .collect();
        let files = pane("tools-pages", &self.pages, files.height, groups);
        let body = div().flex_1().min_h(Pixels::ZERO).flex();
        if !self.arranges() {
            return body.child(files);
        }
        let origin = pane_title(p, cx).child(title(tr("tools-origin"))).child(
            div()
                .min_w(Pixels::ZERO)
                .truncate()
                .text_size(metrics::text_small(cx))
                .text_color(p.muted)
                .child(tr("tools-origin-hint")),
        );
        body.child(column().child(origin).child(files)).child(
            column()
                .border_l(metrics::SEPARATOR)
                .border_color(p.border)
                .child(self.made_title(&order, p, cx))
                .child(self.made_pages(&order, p, window, cx)),
        )
    }

    /// Asks for the pictures of the pages in sight, of each file once.
    fn draw_pages(&mut self, order: &[Place], window: &mut Window, cx: &App) {
        let in_sight = self.in_sight(order, cx);
        let side = self.side_of_pages();
        let screen = window.scale_factor();
        let large = self.large.map(|(place, _)| place);
        let Self { rows, session, .. } = self;
        for row in rows {
            let (Some(pages), State::Ready(look)) = (in_sight.get(&row.key), &row.state) else {
                continue;
            };
            let Some(doc) = row.preview.doc.and_then(|id| session.get(id)) else {
                continue;
            };
            row.preview.cache.select(Some(doc.id), session, window);
            let request = |page: usize, scale: f32| RenderRequest {
                page,
                scale: scale * screen,
                preview: true,
                ..Default::default()
            };
            let mut requests: Vec<_> = pages
                .iter()
                .filter_map(|&page| Some(request(page, scale_of(*look.pages.get(page)?, side))))
                .collect();
            if let Some((_, page)) = large.filter(|(key, _)| *key == row.key)
                && let Some(size) = look.pages.get(page)
            {
                requests.insert(0, request(page, large_scale(*size, window)));
            }
            (row.preview.cache).update_thumbnails(doc, &requests, window, cx);
        }
    }

    fn made_title(&self, order: &[Place], p: Palette, cx: &Context<Workspace>) -> Div {
        let mut args = FluentArgs::new();
        args.set("count", order.len());
        let act = |id: &'static str| {
            button(id, p, cx)
                .h(metrics::control_small(cx))
                .label_text(tr(id), cx)
                .tooltip(tr(match id {
                    "tools-empty" => "tools-empty-about",
                    _ => "tools-start-over-about",
                }))
        };
        pane_title(p, cx)
            .child(title(tr("tools-new-pdf")))
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .truncate()
                    .text_size(metrics::text_small(cx))
                    .text_color(p.muted)
                    .child(tr_args("tools-page-count", &args)),
            )
            .when(!order.is_empty(), |title| {
                title.child(act(key("tools-empty")).on_click(cx.listener(
                    |workspace, _, window, cx| {
                        let all = workspace.tools.sequence(cx);
                        workspace.tools.leave_out(&all, window, cx);
                    },
                )))
            })
            .when(self.order.is_some(), |title| {
                title.child(act(key("tools-start-over")).on_click(
                    cx.listener(|workspace, _, window, cx| workspace.tools.start_over(window, cx)),
                ))
            })
    }

    fn made_pages(
        &self,
        order: &[Place],
        p: Palette,
        window: &Window,
        cx: &Context<Workspace>,
    ) -> Div {
        let grid = self.made_grid(cx);
        let visible = grid.visible(Pixels::ZERO, order.len());
        let rows: HashMap<_, _> = self.rows.iter().map(|row| (row.key, row)).collect();
        let tiles: Vec<_> = visible
            .filter_map(|at| {
                let place = order[at];
                let row = rows.get(&place.0)?;
                Some(self.made_page(row, at, order, &grid, p, window, cx))
            })
            .collect();
        let height = grid
            .height(order.len())
            .max(grid.view.end - grid.view.start);
        let area = pane("tools-made", &self.made, height, tiles)
            .drag_over::<PageDrag>(move |area, _, _, _| area.bg(p.hover))
            // Below the pages is the end.
            .on_drop(cx.listener(|workspace, drag: &PageDrag, window, cx| {
                workspace.tools.place(&drag.pages, None, window, cx);
            }));
        match order.is_empty() {
            true => area.child(
                div()
                    .absolute()
                    .inset(Pixels::ZERO)
                    .p(metrics::S24)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_center()
                    .text_color(p.muted)
                    .child(tr("tools-new-pdf-empty")),
            ),
            false => area,
        }
    }

    fn made_page(
        &self,
        row: &Row,
        at: usize,
        order: &[Place],
        grid: &Grid,
        p: Palette,
        window: &Window,
        cx: &Context<Workspace>,
    ) -> AnyElement {
        let place = order[at];
        let (_, page) = place;
        let is_picked = self.picked.contains(&place);
        let stem = make::stem(&row.path);
        let pages = self.together(place, order);
        let label = drag_label(&stem, &pages);
        let mut args = FluentArgs::new();
        args.set("page", at + 1);
        let group = SharedString::from(format!("tools-made-{at}"));
        let taken = pages.clone();
        grid.tile(at)
            .id(page_id("tools-made", place))
            .group(group.clone())
            .test_support()
            .role(Role::Button)
            .aria_label(tr_args("page-number", &args))
            .aria_selected(is_picked)
            .map(|tile| match is_picked {
                true => tile.bg(p.selection),
                false => tile.hover(move |tile| tile.bg(p.hover)),
            })
            .children(row.sheet(page, grid.side, window.scale_factor()))
            .child(
                // Whose page it is.
                div()
                    .w_full()
                    .px(metrics::S4)
                    .flex()
                    .justify_center()
                    .gap(metrics::S4)
                    .text_size(metrics::text_small(cx))
                    .child(
                        div()
                            .min_w(Pixels::ZERO)
                            .truncate()
                            .text_color(p.muted)
                            .child(stem),
                    )
                    .child(div().flex_shrink_0().child((page + 1).to_string())),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .invisible()
                    .group_hover(group, |it| it.visible())
                    .child(
                        button(page_id("tools-leave-out", place), p, cx)
                            .size(metrics::control_small(cx))
                            .p(Pixels::ZERO)
                            .bg(p.paper)
                            .border(metrics::SEPARATOR)
                            .border_color(p.border)
                            .accessibility_label(tr("tools-take-out"))
                            .tooltip(tr("tools-take-out"))
                            .child(icon(regular::DISMISS, metrics::SMALL_ICON, p.ink))
                            .on_click(cx.listener(move |workspace, _, window, cx| {
                                cx.stop_propagation();
                                workspace.tools.leave_out(&taken, window, cx);
                            })),
                    ),
            )
            .on_hover(cx.listener(move |workspace, is_over: &bool, _, _| {
                workspace.tools.point_at((place, true), *is_over);
            }))
            .on_click(cx.listener(move |workspace, event: &ClickEvent, _, cx| {
                workspace.tools.pick(place, event.modifiers(), cx);
            }))
            .on_drag(
                PageDrag {
                    pages,
                    label,
                    palette: p,
                },
                |drag, _, _, cx| cx.new(|_| drag.clone()),
            )
            .drag_over::<PageDrag>(move |tile, _, _, _| {
                tile.border_l(metrics::S3).border_color(p.accent_ink)
            })
            .on_drop(cx.listener(move |workspace, drag: &PageDrag, window, cx| {
                workspace.tools.place(&drag.pages, Some(place), window, cx);
            }))
            .into_any_element()
    }

    fn group(
        &self,
        index: usize,
        grid: &Grid,
        visible: Range<usize>,
        in_new: &BTreeSet<Place>,
        p: Palette,
        window: &Window,
        cx: &Context<Workspace>,
    ) -> Div {
        let arranges = self.arranges();
        let number = self.number(index);
        let kind = self.kind;
        let margins = (kind == Kind::Crop).then(|| self.margins(cx)).flatten();
        let splits_at_cuts = kind == Kind::Split && self.options.by == SplitBy::Cuts;
        let every = (kind == Kind::Split && self.options.by == SplitBy::Count)
            .then(|| {
                typed(&self.fields.as_ref()?.count, cx)
                    .parse::<usize>()
                    .ok()
            })
            .flatten()
            .filter(|count| *count > 0);
        let row = &self.rows[index];
        let key = row.key;
        let used: BTreeSet<_> = match arranges {
            true => {
                let pages = in_new.range((key, 0)..=(key, usize::MAX));
                pages.map(|(_, page)| *page).collect()
            }
            false => {
                let used = row.pages(kind, cx).unwrap_or_default();
                used.into_iter().collect()
            }
        };
        let mut cuts: BTreeSet<_> = BTreeSet::new();
        if splits_at_cuts {
            cuts.extend(row.cuts());
        } else if let Some(every) = every {
            cuts.extend(used.iter().copied().step_by(every).skip(1));
        }
        let name = file_name(&row.path);
        let mut args = FluentArgs::new();
        args.set("used", used.len());
        args.set("count", row.count());
        let about = match &row.state {
            State::Reading => tr("tools-reading"),
            State::Ready(_) => tr_args("tools-used-of", &args),
            State::Failed(trouble) => trouble.message.clone(),
        };
        let head = div()
            .id(("tools-group", row.key))
            .h(HEAD)
            .flex()
            .items_center()
            .gap(metrics::S8)
            .cursor_grab()
            .child(icon(regular::LINE_HORIZONTAL_3, metrics::ICON, p.muted))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(match kind {
                        Kind::Bundle => p.accent_ink,
                        _ => p.muted,
                    })
                    .child(number),
            )
            .child(
                div()
                    .min_w(Pixels::ZERO)
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name.clone()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(metrics::text_small(cx))
                    .text_color(p.muted)
                    .child(about),
            )
            .when(arranges && row.count() > 0, |head| {
                let count = row.count();
                let all = used.len() == count;
                let id = match all {
                    true => "tools-remove-all",
                    false => "tools-add-all",
                };
                head.child(div().flex_1()).child(
                    button((id, key), p, cx)
                        .h(metrics::control_small(cx))
                        .label_text(tr(id), cx)
                        .on_click(cx.listener(move |workspace, _, window, cx| {
                            let pages = (0..count).map(|page| (key, page));
                            let tools = &mut workspace.tools;
                            if all {
                                tools.leave_out(&pages.collect::<Vec<_>>(), window, cx);
                            } else {
                                let order = tools.sequence(cx);
                                let new = pages.filter(|place| !order.contains(place));
                                tools.place(&new.collect::<Vec<_>>(), None, window, cx);
                            }
                        })),
                )
            })
            .on_drag(
                RowDrag {
                    index,
                    label: name.into(),
                    palette: p,
                },
                |drag, _, _, cx| cx.new(|_| drag.clone()),
            );

        let sizes = match &row.state {
            State::Ready(look) => &look.pages[..],
            _ => &[],
        };
        let screen = window.scale_factor();
        let stem = make::stem(&row.path);
        let tiles = visible.map(|page| {
            let [width, height] = sizes[page];
            let scale = scale_of(sizes[page], grid.side);
            let is_used = used.contains(&page);
            let is_cut = cuts.contains(&page);
            let mut args = FluentArgs::new();
            args.set("page", page + 1);
            // What the margins take is seen through a veil.
            let crop = margins
                .filter(|_| is_used)
                .map(|[left, top, right, bottom]| {
                    let veil = || div().absolute().bg(p.accent.opacity(0.35));
                    let side =
                        |points: f32, most: f32| px((points * scale).clamp(0., most * scale));
                    let (left, right) = (side(left, width), side(right, width));
                    let (top, bottom) = (side(top, height), side(bottom, height));
                    div()
                        .absolute()
                        .inset(Pixels::ZERO)
                        .overflow_hidden()
                        .child(veil().top_0().bottom_0().left_0().w(left))
                        .child(veil().top_0().bottom_0().right_0().w(right))
                        .child(veil().top_0().left(left).right(right).h(top))
                        .child(veil().bottom_0().left(left).right(right).h(bottom))
                });
            let pages = vec![(key, page)];
            let drag = PageDrag {
                label: drag_label(&stem, &pages),
                pages,
                palette: p,
            };
            grid.tile(page)
                .id(page_id("tools-page", (key, page)))
                .test_support()
                .role(Role::Button)
                .aria_label(tr_args("page-number", &args))
                .hover(move |tile| tile.bg(p.hover))
                // A line where a new PDF starts.
                .when(is_cut, |tile| {
                    tile.child(
                        div()
                            .absolute()
                            .left_0()
                            .top(metrics::S4)
                            .bottom(metrics::S4)
                            .w(metrics::S3)
                            .rounded(metrics::S2)
                            .bg(p.accent),
                    )
                })
                .children(row.sheet(page, grid.side, screen).map(|sheet| {
                    sheet
                        .when(!is_used, |sheet| {
                            sheet.opacity(if arranges { 0.6 } else { 0.25 })
                        })
                        .children(crop)
                }))
                .child(
                    div()
                        .text_size(metrics::text_small(cx))
                        .text_color(if is_used { p.ink } else { p.muted })
                        .when((arranges || kind == Kind::Extract) && is_used, |label| {
                            label
                                .px(metrics::S6)
                                .rounded(metrics::RADIUS)
                                .bg(p.selection)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .child((page + 1).to_string()),
                )
                .on_hover(cx.listener(move |workspace, is_over: &bool, _, _| {
                    workspace.tools.point_at(((key, page), false), *is_over);
                }))
                .on_click(
                    cx.listener(move |workspace, event: &ClickEvent, window, cx| {
                        let extend = event.modifiers().shift;
                        workspace.tools.click_page(key, page, extend, window, cx);
                    }),
                )
                .when(arranges, |tile| {
                    tile.on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                })
        });
        let group = div()
            .border_b(metrics::SEPARATOR)
            .border_color(p.border)
            .child(head)
            .children(tiles);
        table::takes_rows(group, index, p, cx)
    }
}

fn scale_of([width, height]: [f32; 2], side: Pixels) -> f32 {
    f32::from(side) / width.max(height).max(1.)
}

impl Row {
    /// A page as small as it is shown, white until it is drawn.
    fn sheet(&self, page: usize, side: Pixels, screen: f32) -> Option<Div> {
        let size = *self.look()?.pages.get(page)?;
        let scale = scale_of(size, side);
        let photo = self.preview.cache.thumbnail(page, scale * screen);
        Some(
            div()
                .relative()
                .w(px(size[0] * scale))
                .h(px(size[1] * scale))
                .bg(white())
                .shadow_sm()
                .children(photo.map(|photo| img(photo).size_full())),
        )
    }
}

/// What a page is scaled by to fill the window.
fn large_scale([width, height]: [f32; 2], window: &Window) -> f32 {
    let room = window.viewport_size();
    let across = f32::from(room.width) * 0.5 / width.max(1.);
    let down = (f32::from(room.height) - 200.) / height.max(1.);
    across.min(down).max(0.1)
}

impl Tools {
    fn point_at(&mut self, page: (Place, bool), is_over: bool) {
        if is_over {
            self.under = Some(page);
        } else if self.under == Some(page) {
            self.under = None;
        }
    }

    /// The page before or after the one that is large, as they are shown.
    fn step(&mut self, forward: bool, cx: &App) {
        let Some((place, is_new)) = self.large else {
            return;
        };
        let pages = match is_new {
            true => self.sequence(cx),
            false => {
                let rows = self.rows.iter();
                rows.flat_map(|row| (0..row.count()).map(|page| (row.key, page)))
                    .collect()
            }
        };
        let at = pages.iter().position(|page| *page == place);
        let next = at.and_then(|at| match forward {
            true => at.checked_add(1),
            false => at.checked_sub(1),
        });
        if let Some(next) = next.and_then(|at| pages.get(at)) {
            self.large = Some((*next, is_new));
        }
    }

    /// A page large enough to read, over the others.
    pub(super) fn large_page(
        &self,
        p: Palette,
        window: &Window,
        cx: &Context<Workspace>,
    ) -> Option<AnyElement> {
        let ((key, page), _) = self.large?;
        let row = self.rows.iter().find(|row| row.key == key)?;
        let size = *row.look()?.pages.get(page)?;
        let (scale, screen) = (large_scale(size, window), window.scale_factor());
        // The small picture stands in until the large one is drawn.
        let small = scale_of(size, self.side_of_pages());
        let cache = &row.preview.cache;
        let photo = cache.thumbnail(page, scale * screen);
        let photo = photo.or_else(|| cache.thumbnail(page, small * screen));
        let mut args = FluentArgs::new();
        args.set("page", page + 1);
        let sheet = div()
            .w(px(size[0] * scale))
            .h(px(size[1] * scale))
            .bg(white())
            .shadow_lg()
            .children(photo.map(|photo| img(photo).size_full()));
        Some(
            div()
                .id("tools-large")
                .test_support()
                .absolute()
                .inset(Pixels::ZERO)
                .occlude()
                .bg(p.ribbon.opacity(0.94))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics::S8)
                .child(sheet)
                .child(format!(
                    "{} · {}",
                    file_name(&row.path),
                    tr_args("page-number", &args)
                ))
                .child(
                    div()
                        .text_size(metrics::text_small(cx))
                        .text_color(p.muted)
                        .child(tr("tools-large-hint")),
                )
                .on_click(cx.listener(|workspace, _, _, cx| {
                    workspace.tools.large = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

impl Workspace {
    /// Space shows the page below the pointer large, and the arrows the next ones.
    pub(in crate::workspace) fn tools_key(
        &mut self,
        keys: &Keystroke,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let tools = &mut self.tools;
        if self.screens.active != Some(Screen::Tools)
            || tools.shown != Shown::Pages
            || keys.modifiers != Modifiers::none()
            || !self.focus.is_focused(window)
        {
            return false;
        }
        match (keys.key.as_str(), tools.large) {
            ("space", None) if tools.under.is_some() => tools.large = tools.under,
            ("space" | "escape", Some(_)) => tools.large = None,
            ("left" | "up", Some(_)) => tools.step(false, cx),
            ("right" | "down", Some(_)) => tools.step(true, cx),
            _ => return false,
        }
        cx.notify();
        true
    }
}

fn drag_label(stem: &str, pages: &[Place]) -> SharedString {
    match pages {
        [(_, page)] => format!("{stem} · {}", page + 1).into(),
        _ => {
            let mut args = FluentArgs::new();
            args.set("count", pages.len());
            tr_args("tools-page-count", &args)
        }
    }
}

fn title(text: SharedString) -> Div {
    div()
        .flex_shrink_0()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn column() -> Div {
    div()
        .flex_1()
        .min_w(Pixels::ZERO)
        .h_full()
        .flex()
        .flex_col()
}

fn pane_title(p: Palette, cx: &App) -> Div {
    div()
        .flex_shrink_0()
        .h(metrics::row_double(cx))
        .px(metrics::S16)
        .flex()
        .items_center()
        .gap(metrics::S8)
        .border_b(metrics::SEPARATOR)
        .border_color(p.border)
}

/// Pages that scroll. Only those in sight are there.
fn pane(
    id: &'static str,
    scrollbar: &PageScrollbar<ScrollHandle>,
    height: Pixels,
    pages: Vec<AnyElement>,
) -> Div {
    let scroll = scrollbar.handle().clone();
    let (viewport, offset) = (scroll.bounds(), scroll.offset());
    div()
        .relative()
        .flex_1()
        .min_h(Pixels::ZERO)
        .min_w(Pixels::ZERO)
        .child(
            div()
                .id(id)
                .test_support()
                .absolute()
                .inset(Pixels::ZERO)
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .px(metrics::S16)
                .child(div().relative().w_full().h(height).children(pages)),
        )
        .child(scrollbar.overlay())
        .on_prepaint(move |_, window, _| {
            if viewport != scroll.bounds() || offset != scroll.offset() {
                window.request_animation_frame();
            }
        })
}

impl Workspace {
    /// Opens the files whose pages are in sight, and closes the others.
    pub(in crate::workspace) fn prepare_tool_pages(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tools = &mut self.tools;
        let shows = self.screens.active == Some(Screen::Tools) && tools.shown == Shown::Pages;
        let in_sight = match shows {
            true => tools.in_sight(&tools.sequence(cx), cx),
            false => BTreeMap::new(),
        };
        let mut open = tools
            .rows
            .iter()
            .filter(|row| row.preview.doc.is_some())
            .count();
        let Tools { rows, session, .. } = tools;
        let mut waiting = Vec::new();
        for row in rows {
            let is_in_sight = in_sight.contains_key(&row.key);
            if row.preview.doc.is_some() && !is_in_sight && (!shows || open > MOST_OPEN) {
                row.preview.close(session, window);
                open -= 1;
            }
            if is_in_sight
                && row.preview.doc.is_none()
                && !row.preview.is_opening
                && row.look().is_some()
            {
                row.preview.is_opening = true;
                waiting.push((row.key, row.seen, row.path.clone()));
            }
        }
        if waiting.is_empty() {
            return;
        }
        let context = session.open_context();
        let open = Arc::new(self.open_files().unwrap_or_default());
        cx.spawn(async move |workspace, cx| {
            for (key, seen, path) in waiting {
                let (open, context) = (open.clone(), context.clone());
                let prepared = cx
                    .background_executor()
                    .spawn(async move {
                        let bytes = as_pdf(&path, &open).ok()?;
                        let password = open.get(&path).and_then(|(_, password)| password.as_ref());
                        let password = password.map(|password| password.as_str());
                        context
                            .prepare_open(file_name(&path), None, bytes, password)
                            .ok()
                    })
                    .await;
                let shown = workspace.update(cx, |workspace, cx| {
                    let Tools { rows, session, .. } = &mut workspace.tools;
                    let row = rows.iter_mut().find(|row| row.key == key);
                    if let Some(row) = row.filter(|row| row.seen == seen && row.preview.is_opening)
                    {
                        // One that cannot open keeps its empty pages.
                        if let Some(prepared) = prepared {
                            row.preview.doc = Some(session.commit_open(prepared));
                            row.preview.is_opening = false;
                        }
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}
