use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Instant,
};

use gpui_kit::{
    base::{AutoScroll, ElementExt as _},
    component::menu::{ContextMenuExt, PopupMenuItem},
    prelude::*,
    *,
};
use pdfcraft_engine::{DocId, Document};
use pdfcraft_render::{PageInfo, PageText};
use shell::widgets::tooltip;

use super::{
    Navigation, PageCache, PageSelection, Reader, Rotation, TextPoint, TextSelection, fraction_at,
};
use crate::{
    l10n::tr,
    tool::{CommentTool, Tool},
    workspace::{AnnotationHit, AnnotationOutline, Workspace},
};

#[derive(Default)]
pub(super) struct Interaction {
    pub(super) selection: Cell<Option<TextSelection>>,
    drag: Cell<Option<(TextSelection, Point<Pixels>)>>,
    dragged: Cell<bool>,
    scroll_frame: Cell<Option<Instant>>,
    cursor: Cell<Option<(usize, CursorStyle)>>,
    annotation: Cell<Option<AnnotationDrag>>,
    pub(super) hovered_annotation: Cell<Option<AnnotationOutline>>,
    space: Cell<Option<Navigation>>,
    pan: Cell<Option<(Point<Pixels>, Point<Pixels>)>>,
    panned: Cell<bool>,
    pressed: Cell<Option<(usize, Point<Pixels>)>>,
    ink: RefCell<Vec<[f32; 2]>>,
}

#[derive(Clone, Copy)]
struct AnnotationDrag {
    doc: DocId,
    hit: AnnotationHit,
    down: Point<Pixels>,
    // Page bounds in scroll-content coordinates, independent of virtualization.
    page: Bounds<Pixels>,
}

impl AnnotationDrag {
    fn region(
        self,
        mut region: PageSelection,
        pointer: Point<Pixels>,
        scroll: &ScrollHandle,
        rotation: Rotation,
    ) -> PageSelection {
        region.end = rotation.inverse().point(
            fraction_at(
                pointer - scroll.bounds().origin - scroll.offset(),
                self.page,
            ),
            [1., 1.],
        );
        region
    }
}

impl Interaction {
    pub(super) fn cancel_gesture(&self) {
        self.selection.set(None);
        self.end_text_drag();
        self.pan.set(None);
        self.space.set(None);
        self.cursor.set(None);
        self.annotation.set(None);
        self.hovered_annotation.set(None);
        self.pressed.set(None);
        self.ink.borrow_mut().clear();
    }

    pub(super) fn text_dragging(&self) -> bool {
        self.drag.get().is_some()
    }

    pub(super) fn annotation_hit(&self) -> Option<AnnotationHit> {
        self.annotation.get().map(|drag| drag.hit)
    }

    pub(super) fn ink_preview(&self, page: usize) -> Option<Vec<[f32; 2]>> {
        let points = self.ink.borrow();
        (self.pressed.get().is_some_and(|(active, _)| active == page) && points.len() > 1)
            .then(|| points.clone())
    }

    fn end_text_drag(&self) -> bool {
        self.scroll_frame.set(None);
        self.drag.take().is_some()
    }

    fn drag_anchor(&self, pointer: Point<Pixels>) -> Option<TextSelection> {
        let (anchor, down) = self.drag.get()?;
        if (pointer.x - down.x).abs().max((pointer.y - down.y).abs()) > px(2.) {
            self.dragged.set(true);
        }
        self.dragged.get().then_some(anchor)
    }
}

pub(super) struct PageInput {
    pub doc: DocId,
    pub page: usize,
    pub info: PageInfo,
    pub text: Option<Arc<PageText>>,
    pub rotation: Rotation,
    pub tool: Tool,
    pub scale: f32,
}

impl PageInput {
    fn normalized(&self, pointer: Point<Pixels>, bounds: Bounds<Pixels>) -> [f32; 2] {
        self.rotation
            .inverse()
            .point(fraction_at(pointer, bounds), [1., 1.])
    }

    fn at(&self, pointer: Point<Pixels>, bounds: Bounds<Pixels>) -> [f32; 2] {
        let [x, y] = self.normalized(pointer, bounds);
        [x * self.info.width, y * self.info.height]
    }
}

impl Reader {
    pub(super) fn scroll_drag(
        &self,
        tool: Tool,
        doc: &Document,
        cache: &PageCache,
        window: &Window,
        cx: &App,
    ) {
        let scroll = self.scrollbar.handle();
        let viewport = scroll.bounds();
        let pointer = window.mouse_position();
        let annotation = self.input.annotation.get().filter(|drag| {
            drag.hit.can_drag() && (self.input.dragged.get() || moved(drag.down, pointer))
        });
        let anchor = tool
            .selects_text()
            .then(|| self.input.drag_anchor(pointer))
            .flatten();
        if self.input.space.get().is_some() || (anchor.is_none() && annotation.is_none()) {
            self.input.scroll_frame.set(None);
            return;
        }
        let delta_y = (viewport.size.height > px(32.))
            .then(|| AutoScroll::compute_delta(pointer.y, viewport))
            .flatten();
        let delta_x = (annotation.is_some() && viewport.size.width > px(32.))
            .then(|| {
                let transposed = Bounds::new(
                    point(viewport.top(), viewport.left()),
                    size(viewport.size.height, viewport.size.width),
                );
                AutoScroll::compute_delta(pointer.x, transposed)
            })
            .flatten();
        if delta_x.is_none() && delta_y.is_none() {
            self.input.scroll_frame.set(None);
            if let Some(drag) = annotation
                && let Some(region) = self.selection.get()
            {
                self.input.dragged.set(true);
                self.selection
                    .set(Some(drag.region(region, pointer, scroll, self.rotation)));
            }
            return;
        }
        let now = cx.background_executor().now();
        let frames = self
            .input
            .scroll_frame
            .replace(Some(now))
            .map_or(1., |last| {
                (now.duration_since(last).as_secs_f32() * 60.).min(2.)
            });
        let offset = scroll.offset();
        let mut at = Point::default() - offset;
        at.x += delta_x.unwrap_or_default() * frames;
        at.y += delta_y.unwrap_or_default() * frames;
        if let Some(drag) = annotation {
            // An annotation remains on its original page. Only expose more of
            // that page, and preserve the current offset if already at its edge.
            at.x = at.x.clamp(
                drag.page.left().min(-offset.x),
                (drag.page.right() - viewport.size.width).max(-offset.x),
            );
            at.y = at.y.clamp(
                drag.page.top().min(-offset.y),
                (drag.page.bottom() - viewport.size.height).max(-offset.y),
            );
            self.input.dragged.set(true);
        }
        self.set_scroll(at);
        if offset != scroll.offset() {
            window.request_animation_frame();
        }
        if let Some(drag) = annotation
            && let Some(region) = self.selection.get()
        {
            self.selection
                .set(Some(drag.region(region, pointer, scroll, self.rotation)));
        }
        let Some(anchor) = anchor else { return };

        let pointer = point(
            pointer.x.clamp(viewport.left(), viewport.right()),
            pointer.y.clamp(viewport.top(), viewport.bottom()),
        );
        let local = pointer - viewport.origin - scroll.offset();
        let visible = if self.mode == super::PageMode::Continuous {
            self.layout
                .visible(-scroll.offset().y, viewport.size.height)
        } else {
            self.spread()
        };
        // In the gutter, use the closest visible text-bearing page. A blank
        // or still-loading page must not move the head back to the anchor.
        let mut nearest = None;
        for page in visible {
            let Some(text) = cache.current_text(doc, page) else {
                continue;
            };
            let bounds = self.page_bounds(page, viewport.size);
            let distance = (bounds.top() - local.y)
                .max(local.y - bounds.bottom())
                .max(Pixels::ZERO)
                + (bounds.left() - local.x)
                    .max(local.x - bounds.right())
                    .max(Pixels::ZERO);
            if nearest.is_some_and(|(best, _)| distance >= best) {
                continue;
            }
            let info = &doc.info.pages[page];
            let [x, y] = self
                .rotation
                .inverse()
                .point(fraction_at(local, bounds), [1., 1.]);
            if let Some(glyph) = text.nearest(x * info.width, y * info.height) {
                nearest = Some((distance, TextPoint { page, glyph }));
            }
        }
        if let Some((_, head)) = nearest {
            self.input.selection.set(Some(anchor.extend(head)));
        }
    }

    pub(crate) fn start_space_pan(&self, backward: bool) {
        if self.input.space.get().is_none() {
            self.input.space.set(Some(if backward {
                Navigation::PageUp
            } else {
                Navigation::PageDown
            }));
            self.input.panned.set(false);
        }
    }

    pub(crate) fn end_space_pan(&self) -> Option<Navigation> {
        self.input.pan.set(None);
        self.input.space.take().filter(|_| !self.input.panned.get())
    }

    pub(super) fn pane_input(&self, pane: Div, tool: Tool, cx: &Context<Workspace>) -> Div {
        let mut pane = pane.cursor(tool.cursor());
        if self.input.space.get().is_some() || tool == Tool::Hand {
            pane = pane.cursor(if self.input.pan.get().is_some() {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            });
        } else if let Some(hit) = self.input.annotation_hit() {
            pane = pane.cursor(hit.cursor(self.rotation.dimensions([false, true])[0], true));
        }
        let input = self.input.clone();
        let scroll = self.scrollbar.handle().clone();
        let pan = input.clone();
        let drag = input.clone();
        let pan_end = input.clone();
        let release_outside = input.clone();
        let handle = scroll.clone();
        let release_annotation = (tool == Tool::Select).then(|| {
            let input = self.input.clone();
            let region = self.selection.clone();
            let scroll = scroll.clone();
            let rotation = self.rotation;
            cx.listener(move |workspace, event: &MouseUpEvent, window, cx| {
                let Some(drag) = input.annotation.take() else {
                    return;
                };
                input.scroll_frame.set(None);
                input.pressed.set(None);
                input.hovered_annotation.set(None);
                input.cursor.set(None);
                let Some(mut region) = region.take() else {
                    return;
                };
                let dragged = input.dragged.get() || moved(drag.down, event.position);
                input.dragged.set(dragged);
                if dragged {
                    region = drag.region(region, event.position, &scroll, rotation);
                }
                workspace.finish_annotation(
                    drag.doc,
                    drag.hit,
                    region,
                    event.click_count,
                    window,
                    cx,
                );
                window.refresh();
            })
        });
        if tool.selects_text() {
            pane = pane.child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        // An annotation gesture owns the release even when another
                        // element covers the pointer or the page scrolls away.
                        if let Some(release) = release_annotation {
                            window.on_mouse_event(
                                move |event: &MouseUpEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Capture
                                        && event.button == MouseButton::Left
                                    {
                                        release(event, window, cx);
                                    }
                                },
                            );
                        }
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                            if phase == DispatchPhase::Capture
                                && event.pressed_button == Some(MouseButton::Left)
                                && (drag.annotation.get().is_some()
                                    || drag.drag_anchor(event.position).is_some())
                            {
                                window.refresh();
                            }
                        });
                    },
                )
                .absolute()
                .inset(Pixels::ZERO),
            );
        }
        pane.on_mouse_down(MouseButton::Left, move |event, window, _| {
            if input.space.get().is_some() || tool == Tool::Hand {
                input.pan.set(Some((event.position, scroll.offset())));
                input.panned.set(true);
                window.refresh();
            }
        })
        .on_mouse_move(move |event, window, _| {
            if let Some((start, offset)) = pan.pan.get()
                && event.pressed_button == Some(MouseButton::Left)
            {
                let max = handle.max_offset();
                let next = offset + event.position - start;
                handle.set_offset(point(
                    next.x.clamp(-max.x, Pixels::ZERO),
                    next.y.clamp(-max.y, Pixels::ZERO),
                ));
                window.refresh();
            }
        })
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |workspace, _, window, cx| {
                let ended_pan = pan_end.pan.take().is_some();
                if pan_end.end_text_drag() {
                    if let Tool::Comment(CommentTool::Markup(kind)) = tool {
                        workspace.finish_markup(kind, cx);
                    }
                    window.refresh();
                } else if ended_pan {
                    window.refresh();
                }
            }),
        )
        .on_mouse_up_out(MouseButton::Left, move |_, window, _| {
            let ended_pan = release_outside.pan.take().is_some();
            let ended_drag = release_outside.end_text_drag();
            if ended_drag && matches!(tool, Tool::Comment(CommentTool::Markup(_))) {
                release_outside.selection.set(None);
            }
            if ended_drag || ended_pan {
                window.refresh();
            }
        })
    }

    pub(super) fn page_input(
        &self,
        page: Stateful<Div>,
        spec: PageInput,
        cx: &Context<Workspace>,
    ) -> Stateful<Div> {
        let page_index = spec.page;
        let drawn = Rc::new(Cell::new(Bounds::default()));
        let draw = drawn.clone();
        let click_bounds = drawn.clone();
        let hover_bounds = drawn.clone();
        let release_bounds = drawn.clone();
        let press = Rc::new(spec);
        let hover = press.clone();
        let click = press.clone();
        let selected = self.selected.clone();
        let region = self.selection.clone();
        let area_drag = self.selection.clone();
        let input = self.input.clone();
        let pointer = input.clone();
        let link = input.clone();
        let release = input.clone();
        let outside = input.clone();
        let area_release = region.clone();
        let area_outside = region.clone();
        let leave = pointer.clone();
        let release_spec = press.clone();
        let scroll = self.scrollbar.handle().clone();
        let tool = press.tool;
        let draw_ink = tool == Tool::Comment(CommentTool::Ink);

        let cursor = (input.space.get().is_none() && tool != Tool::Hand)
            .then(|| input.cursor.get())
            .flatten()
            .filter(|(index, _)| *index == page_index);
        page.when(
            tool == Tool::Select && input.space.get().is_none(),
            |page| page.cursor(cursor.map_or(CursorStyle::Arrow, |(_, cursor)| cursor)),
        )
        .on_prepaint(move |bounds, _, _| draw.set(bounds))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |workspace, event: &MouseDownEvent, window, cx| {
                if input.space.get().is_some() || tool == Tool::Hand {
                    return;
                }
                let bounds = drawn.get();
                let at = press.at(event.position, bounds);
                let start = press.normalized(event.position, bounds);
                selected.set(Some(page_index));
                input.pressed.set(Some((page_index, event.position)));
                if draw_ink {
                    *input.ink.borrow_mut() = vec![start];
                }
                region.set(Some(PageSelection {
                    page: page_index,
                    start,
                    end: start,
                }));
                input.dragged.set(false);
                input.end_text_drag();
                let initial = input.selection.take();
                input.annotation.set(None);
                if tool == Tool::Select {
                    let hit = (!event.modifiers.shift)
                        .then(|| {
                            workspace.annotation_hit(press.doc, page_index, at, 5. / press.scale)
                        })
                        .flatten();
                    if let Some(hit) = hit {
                        workspace.select_annotation(press.doc, hit, cx);
                        input.annotation.set(Some(AnnotationDrag {
                            doc: press.doc,
                            hit,
                            down: event.position,
                            page: Bounds::new(
                                bounds.origin - scroll.bounds().origin - scroll.offset(),
                                bounds.size,
                            ),
                        }));
                        input.cursor.set(Some((
                            page_index,
                            hit.cursor(press.rotation.dimensions([false, true])[0], true),
                        )));
                        return;
                    }
                    workspace.clear_page_annotation(cx);
                }
                if let Tool::Comment(CommentTool::Markup(_)) = tool
                    && press
                        .text
                        .as_ref()
                        .is_some_and(|text| text.glyphs.is_empty())
                {
                    workspace.markup_without_text(cx);
                }
                if tool.selects_text()
                    && let Some(text) = &press.text
                {
                    let [x, y] = at;
                    if let Some(glyph) = text.nearest(x, y) {
                        let spot = TextPoint {
                            page: page_index,
                            glyph,
                        };
                        let selection = if event.modifiers.shift {
                            initial.map(|range| range.extend(spot))
                        } else {
                            None
                        }
                        .unwrap_or_else(|| {
                            TextSelection::click(page_index, glyph, event.click_count, text)
                        });
                        input.drag.set(Some((selection, event.position)));
                        if tool == Tool::Select
                            && (event.modifiers.shift
                                || (event.click_count > 1 && text.glyph_at(x, y).is_some()))
                        {
                            input.selection.set(Some(selection));
                        }
                    }
                }
                window.refresh();
            }),
        )
        .on_mouse_move(
            cx.listener(move |workspace, event: &MouseMoveEvent, window, cx| {
                if pointer.space.get().is_some() || tool == Tool::Hand {
                    return;
                }
                let bounds = hover_bounds.get();
                let [x, y] = hover.at(event.position, bounds);
                let over_text = hover
                    .text
                    .as_ref()
                    .is_some_and(|text| text.glyph_at(x, y).is_some());
                let annotation = if tool == Tool::Select {
                    pointer.annotation_hit().or_else(|| {
                        workspace.annotation_hit(hover.doc, page_index, [x, y], 5. / hover.scale)
                    })
                } else {
                    None
                };
                let cursor = if tool != Tool::Select {
                    tool.cursor()
                } else if let Some(hit) = annotation {
                    hit.cursor(
                        hover.rotation.dimensions([false, true])[0],
                        pointer.annotation.get().is_some(),
                    )
                } else if workspace.is_link_at(hover.doc, page_index, [x, y]) {
                    CursorStyle::PointingHand
                } else if over_text {
                    CursorStyle::IBeam
                } else {
                    CursorStyle::Arrow
                };
                let outline = annotation.map(AnnotationHit::outline);
                let changed = pointer.hovered_annotation.replace(outline) != outline;
                if pointer.cursor.replace(Some((page_index, cursor))) != Some((page_index, cursor))
                    || changed
                {
                    cx.notify();
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                if let Some((_, down)) = pointer
                    .pressed
                    .get()
                    .filter(|(page, _)| *page == page_index)
                {
                    let delta = event.position - down;
                    if delta.x.abs().max(delta.y.abs()) > px(2.) {
                        pointer.dragged.set(true);
                    }
                }
                if let Some(mut region) = area_drag.get().filter(|region| region.page == page_index)
                {
                    region.end = hover.normalized(event.position, bounds);
                    if draw_ink
                        && pointer
                            .pressed
                            .get()
                            .is_some_and(|(page, _)| page == page_index)
                    {
                        pointer.ink.borrow_mut().push(region.end);
                    }
                    area_drag.set(Some(region));
                    window.refresh();
                }
                if let Some(anchor) = pointer.drag_anchor(event.position)
                    && let Some(glyph) = hover.text.as_ref().and_then(|text| text.nearest(x, y))
                {
                    pointer.selection.set(Some(anchor.extend(TextPoint {
                        page: page_index,
                        glyph,
                    })));
                    cx.notify();
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |workspace, event: &MouseUpEvent, window, cx| {
                if release.annotation.get().is_some() {
                    return;
                }
                let Some((_, down)) = release
                    .pressed
                    .get()
                    .filter(|(page, _)| *page == page_index)
                else {
                    return;
                };
                release.pressed.set(None);
                let Some(mut region) = area_release.get() else {
                    return;
                };
                let delta = event.position - down;
                let dragged = release.dragged.get() || delta.x.abs().max(delta.y.abs()) > px(2.);
                let end = if dragged {
                    release_spec.normalized(event.position, release_bounds.get())
                } else {
                    region.start
                };
                region.end = end;
                area_release.set(Some(region));
                let mut points = release.ink.take();
                if draw_ink && dragged && points.last() != Some(&end) {
                    points.push(end);
                }
                if let Some(anchor) = release.drag_anchor(event.position)
                    && let Some(glyph) = release_spec.text.as_ref().and_then(|text| {
                        let [x, y] = release_spec.at(event.position, release_bounds.get());
                        text.nearest(x, y)
                    })
                {
                    release.selection.set(Some(anchor.extend(TextPoint {
                        page: page_index,
                        glyph,
                    })));
                }
                workspace.finish_page_gesture(
                    release_spec.doc,
                    tool,
                    region,
                    if dragged { points } else { Vec::new() },
                    window,
                    cx,
                );
                window.refresh();
            }),
        )
        .on_mouse_up_out(MouseButton::Left, move |_, window, _| {
            if outside.annotation.get().is_none()
                && outside
                    .pressed
                    .get()
                    .is_some_and(|(page, _)| page == page_index)
            {
                outside.pressed.set(None);
                outside.ink.borrow_mut().clear();
                area_outside.set(None);
                window.refresh();
            }
        })
        .on_hover(move |hovering, window, _| {
            if !*hovering
                && leave
                    .hovered_annotation
                    .get()
                    .is_some_and(|outline| outline.page == page_index)
            {
                leave.hovered_annotation.set(None);
                window.refresh();
            }
        })
        .on_click(
            cx.listener(move |workspace, event: &ClickEvent, window, cx| {
                if tool != Tool::Select
                    || link.space.get().is_some()
                    || link.dragged.get()
                    || workspace
                        .annotation_hit(
                            click.doc,
                            page_index,
                            click.at(event.position(), click_bounds.get()),
                            5. / click.scale,
                        )
                        .is_some()
                    || event.modifiers().shift
                {
                    return;
                }
                if let ClickEvent::Mouse(event) = event
                    && (event.down.click_count != 1
                        || (event.up.position.x - event.down.position.x)
                            .abs()
                            .max((event.up.position.y - event.down.position.y).abs())
                            > px(2.))
                {
                    return;
                }
                workspace.follow_link(
                    click.doc,
                    page_index,
                    click.at(event.position(), click_bounds.get()),
                    window,
                    cx,
                );
            }),
        )
    }

    pub(super) fn text_menu(
        &self,
        pane: Stateful<Div>,
        copy: bool,
        annotate: bool,
        cx: &Context<Workspace>,
    ) -> AnyElement {
        if self.input.selection.get().is_none() {
            return pane.into_any_element();
        }
        let workspace = cx.weak_entity();
        pane.context_menu(move |mut menu, _, _| {
            if copy {
                let workspace = workspace.clone();
                menu = menu.item(PopupMenuItem::new(tr("copy-pdf-text")).on_click(
                    move |_, _, cx| {
                        let _ = workspace.update(cx, |workspace, cx| workspace.copy_text(cx));
                    },
                ));
            }
            if annotate {
                let highlight = workspace.clone();
                let comment = workspace.clone();
                menu = menu
                    .item(
                        PopupMenuItem::new(tr("highlight-text")).on_click(move |_, _, cx| {
                            let _ =
                                highlight.update(cx, |workspace, cx| workspace.highlight_text(cx));
                        }),
                    )
                    .item(PopupMenuItem::new(tr("comment-on-text")).on_click(
                        move |_, window, cx| {
                            let _ = comment
                                .update(cx, |workspace, cx| workspace.comment_on_text(window, cx));
                        },
                    ));
            }
            menu
        })
        .into_any_element()
    }
}

fn moved(from: Point<Pixels>, to: Point<Pixels>) -> bool {
    let delta = to - from;
    delta.x.abs().max(delta.y.abs()) > px(2.)
}

pub(super) fn mark_rect(rect: [f32; 4], scale: f32) -> Option<Div> {
    let [left, top, right, bottom] = rect;
    (rect.into_iter().all(f32::is_finite) && right > left && bottom > top).then(|| {
        div()
            .absolute()
            .left(px(left * scale))
            .top(px(top * scale))
            .w(px((right - left) * scale))
            .h(px((bottom - top) * scale))
    })
}

pub(super) fn comment_tip(
    rect: [f32; 4],
    scale: f32,
    index: usize,
    note: SharedString,
) -> Option<AnyElement> {
    Some(
        mark_rect(rect, scale)?
            .id(("pdf-comment-tooltip", index))
            .tooltip(move |window, cx| tooltip(note.clone(), cx).build(window, cx))
            .into_any_element(),
    )
}

impl Reader {
    pub(super) fn text_mark(
        &self,
        rect: [f32; 4],
        tool: Tool,
        info: &PageInfo,
        p: shell::palette::Palette,
    ) -> Option<Div> {
        use pdfcraft_engine::Markup;
        let [left, top, right, bottom] = rect;
        let thickness = ((bottom - top) * 0.1).max(0.75);
        let (rect, color) = match tool {
            Tool::Comment(CommentTool::Markup(Markup::Highlight)) => {
                (rect, p.highlight.opacity(0.55))
            }
            Tool::Comment(CommentTool::Markup(Markup::Underline)) => {
                ([left, bottom - thickness, right, bottom], p.markup)
            }
            Tool::Comment(CommentTool::Markup(Markup::StrikeOut)) => {
                let middle = (top + bottom) / 2.;
                ([left, middle, right, middle + thickness], p.markup)
            }
            _ => (rect, p.accent.opacity(0.34)),
        };
        Some(mark_rect(self.rotation.rect(rect, info), self.layout.scale)?.bg(color))
    }

    pub(super) fn selection_toolbar(
        doc: &Document,
        p: shell::palette::Palette,
        cx: &Context<Workspace>,
    ) -> AnyElement {
        use pdfcraft_engine::Markup;
        use shell::{
            icons::regular,
            interaction::{selection_icon, selection_toolbar},
        };

        let mut controls = Vec::new();
        if doc.allows_annotation() {
            for (id, kind, glyph) in [
                ("selection-highlight", Markup::Highlight, regular::HIGHLIGHT),
                (
                    "selection-underline",
                    Markup::Underline,
                    regular::TEXT_UNDERLINE,
                ),
                (
                    "selection-strike",
                    Markup::StrikeOut,
                    regular::TEXT_STRIKETHROUGH,
                ),
            ] {
                controls.push(
                    selection_icon(id, glyph, tr(crate::tool::markup_label(kind)), p, cx)
                        .on_click(
                            cx.listener(move |workspace, _, _, cx| workspace.mark_text(kind, cx)),
                        )
                        .into_any_element(),
                );
            }
            controls.push(
                selection_icon(
                    "selection-comment",
                    regular::COMMENT,
                    tr("comment-on-text"),
                    p,
                    cx,
                )
                .on_click(
                    cx.listener(|workspace, _, window, cx| workspace.comment_on_text(window, cx)),
                )
                .into_any_element(),
            );
        }
        if doc.allows_copying() {
            controls.push(
                selection_icon("selection-copy", regular::COPY, tr("copy-pdf-text"), p, cx)
                    .on_click(cx.listener(|workspace, _, _, cx| workspace.copy_text(cx)))
                    .into_any_element(),
            );
            controls.push(
                div()
                    .w(shell::metrics::DIVIDER.width)
                    .h(shell::metrics::DIVIDER.height)
                    .mx(shell::metrics::S4)
                    .bg(p.border)
                    .into_any_element(),
            );
            controls.extend(Workspace::local_ai_controls(p, cx));
        }
        selection_toolbar(p, controls).into_any_element()
    }
}
