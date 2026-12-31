use std::{collections::HashSet, ops::Range, rc::Rc};

use fluent_bundle::FluentArgs;
use gpui_kit::{
    base::{Disableable as _, ElementExt as _},
    prelude::*,
    *,
};
use pdfcraft_cos::Document as CosDocument;
use pdfcraft_engine::{BookmarkRow, DocId, Document, Edit, Session, guard, suggest_outline};
use pdfcraft_render::RenderRequest;
use shell::{
    PageScrollbar,
    icons::regular,
    metrics,
    palette::Palette,
    widgets::{ButtonLabel as _, button, icon},
};

use super::Workspace;
use crate::l10n::{tr, tr_args};

pub(super) struct DocumentNavigation {
    thumb_scroll: PageScrollbar<ScrollHandle>,
    bookmark_scroll: PageScrollbar<UniformListScrollHandle>,
    doc: Option<DocId>,
    bookmarks: Option<Bookmarks>,
    current: Option<usize>,
    /// The PDF whose headings are looked for, at this edit of it, and whether
    /// that is done and found none.
    headings: Option<(DocId, u64, bool)>,
}

impl Default for DocumentNavigation {
    fn default() -> Self {
        Self {
            thumb_scroll: PageScrollbar::new(ScrollHandle::new()),
            bookmark_scroll: PageScrollbar::new(UniformListScrollHandle::new()),
            doc: None,
            bookmarks: None,
            current: None,
            headings: None,
        }
    }
}

struct Bookmarks {
    generation: u64,
    rows: Rc<[BookmarkRow]>,
    collapsed: Rc<HashSet<usize>>,
    shown: Rc<[usize]>,
    truncated: bool,
}

#[derive(Default)]
pub(super) struct Thumbnails {
    first: usize,
    entries: Vec<Thumbnail>,
    row_height: Pixels,
    count: usize,
}

struct Thumbnail {
    index: usize,
    size: Size<Pixels>,
    raster_scale: f32,
}

impl Thumbnails {
    pub(super) fn requests(&self) -> impl Iterator<Item = RenderRequest> + '_ {
        self.entries.iter().map(|thumbnail| RenderRequest {
            page: thumbnail.index,
            scale: thumbnail.raster_scale,
            preview: true,
            ..Default::default()
        })
    }
}

impl DocumentNavigation {
    /// Brings the page in front into view again in a panel that opens.
    pub(super) fn reveal_current(&mut self) {
        self.current = None;
    }

    pub(super) fn prepare(
        &mut self,
        doc: &Document,
        session: &Session,
        scale: f32,
        current: Option<usize>,
        [thumbnails, bookmark_tree]: [bool; 2],
        cx: &App,
    ) -> Thumbnails {
        if self.doc != Some(doc.id) {
            self.doc = Some(doc.id);
            self.thumb_scroll = PageScrollbar::new(ScrollHandle::new());
            self.bookmark_scroll = PageScrollbar::new(UniformListScrollHandle::new());
            self.bookmarks = None;
            self.current = None;
        }
        let changed = self.current != current;
        self.current = current;
        if bookmark_tree {
            let generation = doc.edit_generation();
            if self
                .bookmarks
                .as_ref()
                .is_none_or(|bookmarks| bookmarks.generation != generation)
            {
                self.bookmarks = Some(bookmarks(session, doc.id, generation));
            }
        }
        if changed
            && let Some(bookmarks) = &self.bookmarks
            && let Some(row) = bookmarks
                .shown
                .iter()
                .position(|&index| bookmarks.rows[index].page == current && current.is_some())
        {
            self.bookmark_scroll
                .handle()
                .scroll_to_item(row, ScrollStrategy::Top);
        }
        if !thumbnails {
            return Thumbnails::default();
        }

        let box_size = metrics::SIDEBAR_MIN - metrics::S24 * 2.;
        let row_height = box_size + metrics::row(cx) + metrics::S12;
        let scroll = self.thumb_scroll.handle();
        let height = scroll.bounds().size.height;
        let count = doc.info.pages.len();
        if changed && let Some(page) = current {
            let at = row_height * page as f32;
            let y = -scroll.offset().y;
            let new_y = if at < y {
                at
            } else if at + row_height > y + height {
                at + row_height - height
            } else {
                y
            };
            scroll.set_offset(point(
                Pixels::ZERO,
                -new_y.clamp(
                    Pixels::ZERO,
                    (row_height * count as f32 - height).max(Pixels::ZERO),
                ),
            ));
        }
        let y = -scroll.offset().y;
        let range = thumbnail_range(y, height, row_height, count);
        let entries = range
            .clone()
            .map(|index| {
                let page = &doc.info.pages[index];
                let zoom = f32::from(box_size) / page.width.max(page.height).max(1.);
                Thumbnail {
                    index,
                    size: size(px(page.width * zoom), px(page.height * zoom)),
                    raster_scale: zoom * scale,
                }
            })
            .collect();
        Thumbnails {
            first: range.start,
            entries,
            row_height,
            count,
        }
    }
}

fn thumbnail_range(y: Pixels, height: Pixels, row: Pixels, count: usize) -> Range<usize> {
    let first = ((f32::from(y) / f32::from(row)).floor() as usize).min(count);
    let next = ((f32::from(y + height) / f32::from(row)).ceil() as usize).min(count);
    first.saturating_sub(1)..next.saturating_add(1).min(count)
}

fn bookmarks(session: &Session, id: DocId, generation: u64) -> Bookmarks {
    let mut rows = Vec::new();
    let mut truncated = false;
    let mut offset = 0;
    while let Some(page) = session.bookmark_page(id, offset, 512) {
        rows.extend(page.rows);
        truncated |= page.truncated;
        let Some(next) = page.next else { break };
        offset = next;
    }
    let collapsed: HashSet<_> = (0..rows.len())
        .filter(|&index| !rows[index].open && has_children(&rows, index))
        .collect();
    let shown = visible_bookmarks(&rows, &collapsed);
    Bookmarks {
        generation,
        rows: rows.into(),
        collapsed: Rc::new(collapsed),
        shown,
        truncated,
    }
}

fn has_children(rows: &[BookmarkRow], index: usize) -> bool {
    rows.get(index + 1)
        .is_some_and(|next| next.path.len() > rows[index].path.len())
}

fn visible_bookmarks(rows: &[BookmarkRow], collapsed: &HashSet<usize>) -> Rc<[usize]> {
    let mut hidden_depth = None;
    rows.iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let depth = row.path.len();
            if hidden_depth.is_some_and(|hidden| depth > hidden) {
                return None;
            }
            hidden_depth = collapsed.contains(&index).then_some(depth);
            Some(index)
        })
        .collect()
}

#[derive(Clone)]
struct PageDrag {
    doc: DocId,
    generation: u64,
    index: usize,
    label: SharedString,
    p: Palette,
}

impl Render for PageDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(self.p.panel)
            .text_color(self.p.ink)
            .text_size(metrics::text_small(cx))
            .border(metrics::SEPARATOR)
            .border_color(self.p.border)
            .rounded(metrics::RADIUS)
            .px(metrics::S12)
            .py(metrics::S6)
            .child(self.label.clone())
    }
}

impl Workspace {
    pub(super) fn thumbnails(
        &self,
        doc: &Document,
        thumbs: Thumbnails,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let scrollbar = self.navigation.thumb_scroll.clone();
        let scroll = scrollbar.handle().clone();
        let viewport = scroll.bounds();
        let offset = scroll.offset();
        let selected = self.current_page();
        let id = doc.id;
        let generation = doc.edit_generation();
        let editable = doc.editable() && thumbs.count > 1;
        let rows = thumbs.entries.into_iter().map(|thumbnail| {
            let index = thumbnail.index;
            let number = page_label(index);
            let label = &doc.info.pages[index].label;
            let label = if label.is_empty() || *label == (index + 1).to_string() {
                number.clone()
            } else {
                label.clone().into()
            };
            let image = self.page_cache.thumbnail(index, thumbnail.raster_scale);
            let paper = div()
                .w(thumbnail.size.width)
                .h(thumbnail.size.height)
                .flex_shrink_0()
                .bg(p.paper)
                .shadow_sm()
                .children(image.map(|image| img(image).size_full()));
            div()
                .id(("pdf-thumbnail", index))
                .test_support()
                .role(Role::Button)
                .aria_label(number.clone())
                .aria_selected(selected == Some(index))
                .w_full()
                .h(thumbs.row_height)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics::S6)
                .text_size(metrics::text_caption(cx))
                .cursor_pointer()
                .when(selected == Some(index), |row| row.bg(p.selection))
                .hover(move |row| row.bg(p.hover))
                .child(paper)
                .child(label)
                .on_click(cx.listener(move |workspace, _, window, cx| {
                    workspace.go_to(id, index, window, cx);
                }))
                .on_a11y_action(
                    AccessibleAction::Click,
                    shell::accessibility::listen(cx, move |workspace, window, cx| {
                        workspace.go_to(id, index, window, cx);
                    }),
                )
                .when(editable, |row| {
                    row.on_drag(
                        PageDrag {
                            doc: id,
                            generation,
                            index,
                            label: number,
                            p,
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .drag_over::<PageDrag>(move |row, _, _, _| row.bg(p.selection))
                    .on_drop(cx.listener(
                        move |workspace, drag: &PageDrag, _, cx| {
                            workspace.reorder_page(drag, id, index, cx);
                        },
                    ))
                })
        });

        div()
            .relative()
            .flex_1()
            .min_h(Pixels::ZERO)
            .child(
                div()
                    .id("pdf-thumbnail-scroll")
                    .absolute()
                    .inset(Pixels::ZERO)
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .w_full()
                            .h(thumbs.row_height * thumbs.count as f32)
                            .pt(thumbs.row_height * thumbs.first as f32)
                            .children(rows),
                    ),
            )
            .child(scrollbar.overlay())
            .on_prepaint(move |_, window, _| {
                if viewport != scroll.bounds() || offset != scroll.offset() {
                    window.request_animation_frame();
                }
            })
            .into_any_element()
    }

    /// Nothing to show, and how to get it from the headings.
    fn no_bookmarks(&self, id: DocId, p: Palette, cx: &Context<Self>) -> AnyElement {
        let doc = self.session.get(id);
        let looked = self.navigation.headings.filter(|(of, generation, _)| {
            doc.is_some_and(|doc| (*of, *generation) == (doc.id, doc.edit_generation()))
        });
        let (label, about) = match looked {
            Some((.., true)) => ("bookmarks-from-headings", "bookmarks-no-headings"),
            Some((.., false)) => ("bookmarks-looking", "no-bookmarks"),
            None => ("bookmarks-from-headings", "no-bookmarks"),
        };
        div()
            .p(metrics::S12)
            .flex()
            .flex_col()
            .items_start()
            .gap(metrics::S8)
            .child(div().text_color(p.muted).child(tr(about)))
            .when(doc.is_some_and(|doc| doc.allows_assembly()), |empty| {
                empty.child(
                    button("bookmarks-from-headings", p, cx)
                        .border(metrics::SEPARATOR)
                        .border_color(p.border)
                        .label_text(tr(label), cx)
                        .disabled(looked.is_some())
                        .on_click(cx.listener(move |workspace, _, _, cx| {
                            workspace.bookmark_headings(id, cx);
                        })),
                )
            })
            .into_any_element()
    }

    /// Makes a bookmark of each heading, in one step to undo.
    fn bookmark_headings(&mut self, id: DocId, cx: &mut Context<Self>) {
        let Some(doc) = self.session.get(id) else {
            return;
        };
        let generation = doc.edit_generation();
        let (bytes, password) = (doc.bytes.clone(), doc.password.clone());
        self.navigation.headings = Some((id, generation, false));
        cx.notify();
        cx.spawn(async move |workspace, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    guard(|| {
                        let password = password.as_deref();
                        let document = CosDocument::open_with_password(bytes, password).ok()?;
                        Some(suggest_outline::suggest(&document).tree())
                    })
                    .ok()
                    .flatten()
                    .unwrap_or_default()
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                let doc = workspace.session.get(id);
                if doc.is_none_or(|doc| doc.edit_generation() != generation) {
                    return;
                }
                if found.is_empty() {
                    workspace.navigation.headings = Some((id, generation, true));
                    return cx.notify();
                }
                workspace.navigation.headings = None;
                let page = workspace.current_page().unwrap_or(0);
                let edit = Edit::ImportBookmarks {
                    parent: Vec::new(),
                    index: 0,
                    bookmarks: found,
                    replace: false,
                };
                workspace.apply_edit(id, edit, page, cx);
            });
        })
        .detach();
    }

    pub(super) fn bookmark_tree(&self, id: DocId, p: Palette, cx: &Context<Self>) -> AnyElement {
        let Some(bookmarks) = self
            .navigation
            .bookmarks
            .as_ref()
            .filter(|bookmarks| !bookmarks.rows.is_empty())
        else {
            return self.no_bookmarks(id, p, cx);
        };
        let rows = bookmarks.rows.clone();
        let shown = bookmarks.shown.clone();
        let collapsed = bookmarks.collapsed.clone();
        let entity = cx.weak_entity();
        let truncated = bookmarks.truncated;
        let scrollbar = self.navigation.bookmark_scroll.clone();
        let current = self.current_page();
        let items = uniform_list("pdf-bookmark-list", shown.len(), move |range, _, cx| {
            range
                .map(|position| {
                    let index = shown[position];
                    let row = &rows[index];
                    let page = row.page;
                    let view = row.view;
                    let entity = entity.clone();
                    let indent = row.path.len().saturating_sub(1).min(8) as f32;
                    let disclosure = if has_children(&rows, index) {
                        let entity = entity.clone();
                        let closed = collapsed.contains(&index);
                        button(("pdf-bookmark-disclosure", index), p, cx)
                            .size(metrics::control_mini())
                            .p(Pixels::ZERO)
                            .accessibility_label(if closed {
                                tr("expand-bookmark")
                            } else {
                                tr("collapse-bookmark")
                            })
                            .child(icon(
                                if closed {
                                    regular::CHEVRON_RIGHT
                                } else {
                                    regular::CHEVRON_DOWN
                                },
                                metrics::SMALL_ICON,
                                p.ink,
                            ))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let _ = entity.update(cx, |workspace, cx| {
                                    workspace.toggle_bookmark(id, index, cx)
                                });
                            })
                            .into_any_element()
                    } else {
                        div().w(metrics::control_mini()).into_any_element()
                    };
                    div()
                        .id(("pdf-bookmark", index))
                        .test_support()
                        .role(Role::TreeItem)
                        .aria_label(row.title.clone())
                        .aria_selected(page.is_some() && page == current)
                        .h(metrics::row(cx))
                        .pl(metrics::S12 + metrics::INDENT * indent)
                        .pr(metrics::S12)
                        .flex()
                        .items_center()
                        .text_size(metrics::text_small(cx))
                        .when(page.is_some() && page == current, |row| row.bg(p.selection))
                        .when(row.bold, |row| row.font_weight(FontWeight::SEMIBOLD))
                        .when(row.italic, |row| row.italic())
                        .child(disclosure)
                        .child(
                            div()
                                .min_w(Pixels::ZERO)
                                .truncate()
                                .child(row.title.clone()),
                        )
                        .when_some(page, |row, page| {
                            let follow = move |window: &mut Window, cx: &mut App| {
                                let _ = entity.update(cx, |workspace, cx| {
                                    if workspace.active == Some(id) {
                                        workspace.go_to_destination(id, page, view, window, cx);
                                    }
                                });
                            };
                            let follow_accessibly = follow.clone();
                            row.cursor_pointer()
                                .hover(move |row| row.bg(p.hover))
                                .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                                    follow_accessibly(window, cx)
                                })
                                .on_click(move |_, window, cx| follow(window, cx))
                        })
                })
                .collect()
        })
        .track_scroll(scrollbar.handle())
        .size_full();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(Pixels::ZERO)
            .child(
                div()
                    .id("pdf-bookmark-tree")
                    .role(Role::Tree)
                    .relative()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .child(items)
                    .child(scrollbar.overlay()),
            )
            .when(truncated, |body| {
                body.child(
                    div()
                        .p(metrics::S12)
                        .text_color(p.muted)
                        .child(tr("bookmarks-truncated")),
                )
            })
            .into_any_element()
    }

    fn toggle_bookmark(&mut self, id: DocId, index: usize, cx: &mut Context<Self>) {
        if self.active == Some(id)
            && let Some(bookmarks) = self.navigation.bookmarks.as_mut()
        {
            let collapsed = Rc::make_mut(&mut bookmarks.collapsed);
            if !collapsed.remove(&index) {
                collapsed.insert(index);
            }
            bookmarks.shown = visible_bookmarks(&bookmarks.rows, collapsed);
            cx.notify();
        }
    }

    pub(super) fn go_to(
        &mut self,
        id: DocId,
        page: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active == Some(id) {
            self.go_to_destination(id, page, pdfcraft_render::DestView::Top, window, cx);
        }
    }

    fn reorder_page(
        &mut self,
        drag: &PageDrag,
        document: DocId,
        to: usize,
        cx: &mut Context<Self>,
    ) {
        if document != drag.doc || self.active != Some(document) || drag.index == to {
            return;
        }
        let Some(doc) = self.session.get(document) else {
            return;
        };
        if doc.edit_generation() == drag.generation {
            self.apply_edit(
                document,
                Edit::MovePages {
                    pages: vec![drag.index],
                    to,
                },
                to,
                cx,
            );
        }
    }
}

fn page_label(index: usize) -> SharedString {
    let mut args = FluentArgs::new();
    args.set("page", index + 1);
    tr_args("page-number", &args)
}

#[cfg(test)]
mod tests {
    use super::thumbnail_range;
    use gpui_kit::{Pixels, px};

    #[test]
    fn preloads_only_nearby_thumbnails() {
        let row = px(150.);
        assert_eq!(thumbnail_range(Pixels::ZERO, px(400.), row, 231), 0..4);
        assert_eq!(thumbnail_range(px(1500.), px(400.), row, 231), 9..14);
        assert_eq!(thumbnail_range(px(1500.), px(400.), row, 11), 9..11);
    }
}
