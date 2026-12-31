use std::{collections::BTreeSet, ops::Range};

use gpui_kit::base::ElementExt as _;
use pdfcraft_engine::Edit;
use pdfcraft_render::RenderRequest;
use shell::PageScrollbar;

use super::*;

#[derive(Default)]
pub(super) struct Organize {
    target: Option<(DocId, u64)>,
    pages: BTreeSet<usize>,
    anchor: Option<usize>,
    scroll: Option<PageScrollbar<ScrollHandle>>,
}

#[derive(Clone)]
struct PageDrag {
    target: (DocId, u64),
    pages: Vec<usize>,
    label: SharedString,
    palette: Palette,
}

impl Render for PageDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(self.palette.panel)
            .text_color(self.palette.ink)
            .text_size(metrics::text_small(cx))
            .border(metrics::SEPARATOR)
            .border_color(self.palette.border)
            .rounded(metrics::RADIUS)
            .px(metrics::S12)
            .py(metrics::S6)
            .child(self.label.clone())
    }
}

struct Grid {
    columns: usize,
    row_height: Pixels,
    visible: Range<usize>,
    box_size: Pixels,
}

impl Organize {
    pub(super) fn select(&mut self, target: (DocId, u64), page: usize, modifiers: Modifiers) {
        self.target = Some(target);
        if modifiers.shift {
            let anchor = *self.anchor.get_or_insert(page);
            self.pages = (anchor.min(page)..=anchor.max(page)).collect();
        } else {
            self.anchor = Some(page);
            let extend = if cfg!(target_os = "macos") {
                modifiers.platform
            } else {
                modifiers.control
            };
            if extend {
                if !self.pages.remove(&page) {
                    self.pages.insert(page);
                }
            } else {
                self.pages = BTreeSet::from([page]);
            }
        }
    }

    pub(super) fn prepare(&mut self, target: (DocId, u64), page: usize) {
        if self.target != Some(target) {
            if self.target.is_none_or(|(id, _)| id != target.0) {
                self.scroll = Some(PageScrollbar::new(ScrollHandle::new()));
            }
            self.select(target, page, Modifiers::none());
        }
    }

    pub(super) fn pages(&self, doc: &pdfcraft_engine::Document) -> Option<&BTreeSet<usize>> {
        (self.target == Some((doc.id, doc.edit_generation()))).then_some(&self.pages)
    }

    pub(super) fn keep_pages(&mut self, doc: &pdfcraft_engine::Document, pages: Vec<usize>) {
        self.target = Some((doc.id, doc.edit_generation()));
        self.anchor = pages.first().copied();
        self.pages = pages.into_iter().collect();
    }

    pub(super) fn render(
        &self,
        doc: &pdfcraft_engine::Document,
        cache: &mut PageCache,
        side_thumbnails: &[RenderRequest],
        p: Palette,
        window: &mut Window,
        cx: &Context<Workspace>,
    ) -> Div {
        let id = doc.id;
        let target = (id, doc.edit_generation());
        let scrollbar = self.scroll.as_ref().expect("prepared grid").clone();
        let scroll = scrollbar.handle().clone();
        let viewport = scroll.bounds();
        let offset = scroll.offset();
        let count = doc.info.pages.len();
        let box_size = metrics::SIDEBAR_MIN - metrics::S32;
        let row_height = box_size + metrics::row(cx) + metrics::S16;
        let columns = ((f32::from(viewport.size.width - metrics::S24 * 2.)
            / f32::from(box_size + metrics::S24)) as usize)
            .max(1);
        let rows = count.div_ceil(columns);
        let first = ((f32::from(-offset.y) / f32::from(row_height)) as usize).min(rows);
        let next = ((f32::from(viewport.size.height - offset.y) / f32::from(row_height)).ceil()
            as usize)
            .saturating_add(1)
            .min(rows);
        let grid = Grid {
            columns,
            row_height,
            visible: first * columns..(next * columns).min(count),
            box_size,
        };

        let display_scale = window.scale_factor();
        let thumbnails: Vec<_> = grid
            .visible
            .clone()
            .map(|page| {
                let info = &doc.info.pages[page];
                let scale = f32::from(grid.box_size) / info.width.max(info.height).max(1.);
                (
                    page,
                    size(px(info.width * scale), px(info.height * scale)),
                    scale * display_scale,
                )
            })
            .collect();
        let requests: Vec<_> = thumbnails
            .iter()
            .map(|&(page, _, scale)| RenderRequest {
                page,
                scale,
                preview: true,
                ..Default::default()
            })
            .chain(side_thumbnails.iter().copied())
            .collect();
        cache.update_thumbnails(doc, &requests, window, cx);
        let editable = doc.allows_assembly() && count > 1;
        let tiles = thumbnails.into_iter().map(|(page, size, scale)| {
            let selected = self.pages.contains(&page);
            let mut args = FluentArgs::new();
            args.set("page", page + 1);
            let label = tr_args("page-number", &args);
            let column = page % grid.columns;
            let row = page / grid.columns;
            let photo = cache.thumbnail(page, scale);
            let cell = div()
                .id(("organize-page", page))
                .test_support()
                .role(Role::Button)
                .aria_label(label.clone())
                .absolute()
                .left((grid.box_size + metrics::S24) * column as f32)
                .top(grid.row_height * row as f32)
                .w(grid.box_size + metrics::S12)
                .h(grid.row_height - metrics::S4)
                .rounded(metrics::RADIUS)
                .when(selected, |cell| cell.bg(p.selection))
                .hover(move |cell| cell.bg(p.hover))
                .cursor_pointer()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics::S6)
                .child(
                    div()
                        .w(size.width)
                        .h(size.height)
                        .bg(p.paper)
                        .shadow_sm()
                        .children(photo.map(|photo| img(photo).size_full())),
                )
                .child((page + 1).to_string())
                .on_click(
                    cx.listener(move |workspace, event: &ClickEvent, window, cx| {
                        let Some(doc) = workspace.session.get(id) else {
                            return;
                        };
                        if workspace.active == Some(id) && doc.edit_generation() == target.1 {
                            workspace.organizer.select(target, page, event.modifiers());
                            window.focus(&workspace.focus, cx);
                            cx.notify();
                        }
                    }),
                );
            cell.when(editable, |cell| {
                cell.on_drag(
                    PageDrag {
                        target,
                        pages: if selected {
                            self.pages.iter().copied().collect()
                        } else {
                            vec![page]
                        },
                        label,
                        palette: p,
                    },
                    |drag, _, _, cx| cx.new(|_| drag.clone()),
                )
                // The pages go where the line is: after this one from before it, or before it.
                .drag_over::<PageDrag>(move |cell, drag, _, _| {
                    let cell = cell.border_color(p.accent_ink);
                    if drag.pages.contains(&page) {
                        cell
                    } else if drag.pages[0] < page {
                        cell.border_r(metrics::S4)
                    } else {
                        cell.border_l(metrics::S4)
                    }
                })
                .on_drop(cx.listener(move |workspace, drag: &PageDrag, _, cx| {
                    workspace.drop_organize_pages(drag, page, cx);
                }))
            })
        });
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h(Pixels::ZERO)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .child(
                        div()
                            .id("pdf-organize-grid")
                            .test_support()
                            .absolute()
                            .inset(Pixels::ZERO)
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .p(metrics::S24)
                            .child(
                                div()
                                    .relative()
                                    .h(grid.row_height * rows as f32)
                                    .children(tiles),
                            ),
                    )
                    .child(scrollbar.overlay())
                    .on_prepaint(move |_, window, _| {
                        if viewport != scroll.bounds() || offset != scroll.offset() {
                            window.request_animation_frame();
                        }
                    }),
            )
    }
}

impl Workspace {
    fn drop_organize_pages(&mut self, drag: &PageDrag, page: usize, cx: &mut Context<Self>) {
        let (id, generation) = drag.target;
        let Some(doc) = self.session.get(id) else {
            return;
        };
        if self.active != Some(id)
            || doc.edit_generation() != generation
            || drag.pages.contains(&page)
        {
            return;
        }
        let gap = page + usize::from(drag.pages[0] < page);
        // PdfCraft's destination is an index in the order after removing the dragged pages.
        let to = gap - drag.pages.iter().take_while(|&&index| index < gap).count();
        let edit = Edit::MovePages {
            pages: drag.pages.clone(),
            to,
        };
        if self.apply_edit(id, edit, to, cx) {
            let doc = self.session.get(id).expect("edited document");
            self.organizer
                .keep_pages(doc, (to..to + drag.pages.len()).collect());
        }
    }
}
