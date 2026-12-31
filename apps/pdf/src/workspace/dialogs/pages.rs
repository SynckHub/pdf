//! Crop, Resize and Replace Pages.

use std::{cell::Cell, collections::BTreeMap};

use gpui_kit::component::{
    input::{InputEvent, InputState},
    radio::Radio,
};
use pdfcraft_engine::{BoxSpec, Edit, PageBox, ScaleMode, ScaleOrientation, ScaleRequest};
use pdfcraft_render::{PageInfo, RenderRequest};
use shell::widgets::input;

use super::*;

mod area;

use area::{Grip, area_from, dragged, grip, margins_of};
pub(in crate::workspace) use area::{length, written};

/// The room of the picture of a page to crop.
const PICTURE: Pixels = px(264.);
/// The least that is left of a page, in points.
const LEAST: f32 = 10.;
/// Paper by name, in points.
pub(in crate::workspace) const PAPERS: [(&str, [f64; 2]); 5] = [
    ("A4", [595.276, 841.89]),
    ("A3", [841.89, 1190.551]),
    ("A5", [419.528, 595.276]),
    ("Letter", [612., 792.]),
    ("Legal", [612., 1008.]),
];

/// The pages that a dialog changes.
struct Scope {
    target: (DocId, u64),
    /// From 0, in order.
    selected: Vec<usize>,
    count: usize,
    all: bool,
}

impl Scope {
    fn pages(&self) -> Vec<usize> {
        if self.all {
            (0..self.count).collect()
        } else {
            self.selected.clone()
        }
    }
}

/// How much to cut from each side of the pages as they are shown.
pub(super) struct Crop {
    scope: Scope,
    /// Left, top, right and bottom. The area in the picture is only what these say.
    margins: [Entity<InputState>; 4],
    drag: Rc<Cell<Option<Drag>>>,
    _changes: Vec<Subscription>,
}

#[cfg(test)]
impl Crop {
    pub(super) fn type_margins(&self, texts: [&'static str; 4], window: &mut Window, cx: &mut App) {
        for (margin, text) in self.margins.iter().zip(texts) {
            margin.update(cx, |margin, cx| margin.set_value(text, window, cx));
        }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    grip: Grip,
    from: [f32; 2],
    area: [f32; 4],
}

pub(super) struct Resize {
    scope: Scope,
    /// One of `PAPERS`, or a size in the fields.
    paper: Option<usize>,
    width: Entity<InputState>,
    height: Entity<InputState>,
    fill: bool,
}

/// A file that has more or fewer pages than there are to replace.
pub(super) struct Replace {
    scope: Scope,
    name: String,
    bytes: Arc<Vec<u8>>,
    pages: usize,
    first: Entity<InputState>,
}

impl Replace {
    pub(super) fn ready(&self) -> bool {
        self.pages >= self.scope.selected.len()
    }
}

impl Workspace {
    fn page_scope(&self) -> Option<Scope> {
        let doc = self.session.get(self.active?)?;
        if self.dialogs.open() || self.window_state.settings.is_some() {
            return None;
        }
        let selected: Vec<_> = match self.organizer.pages(doc) {
            Some(pages) if self.window_state.ribbon == Ribbon::Organize => {
                pages.iter().copied().collect()
            }
            _ => self.current_page().into_iter().collect(),
        };
        (!selected.is_empty()).then(|| Scope {
            target: (doc.id, doc.edit_generation()),
            selected,
            count: doc.info.pages.len(),
            all: false,
        })
    }

    pub(super) fn start_crop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.page_scope() else {
            return;
        };
        let margins =
            [(); 4].map(|()| cx.new(|cx| InputState::new(window, cx).default_value(written(0.))));
        let changes = margins
            .iter()
            .map(|margin| {
                cx.subscribe(margin, |workspace, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        workspace.dialogs.error = None;
                        cx.notify();
                    }
                })
            })
            .collect();
        let crop = Crop {
            scope,
            margins,
            drag: Rc::default(),
            _changes: changes,
        };
        self.show_dialog(Dialog::Crop(crop), window, cx);
    }

    pub(super) fn start_resize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.page_scope() else {
            return;
        };
        let doc = self.session.get(scope.target.0).expect("active document");
        let page = &doc.info.pages[scope.selected[0]];
        let [width, height] = [page.width, page.height]
            .map(|side| cx.new(|cx| InputState::new(window, cx).default_value(written(side))));
        let resize = Resize {
            scope,
            paper: Some(0),
            width,
            height,
            fill: false,
        };
        self.show_dialog(Dialog::Resize(resize), window, cx);
    }

    /// Asks for the file, and for its pages only when it does not have as many as are selected.
    pub(super) fn start_replace_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.page_scope() else {
            return;
        };
        let open = match self.open_files() {
            Ok(open) => open,
            Err(error) => return self.replace_failed(error, cx),
        };
        let paths = ask_file("replace-pages", cx);
        cx.spawn_in(window, async move |workspace, cx| {
            let path = match paths.await {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(error) => {
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.replace_failed(error, cx);
                    });
                    return;
                }
            };
            let name = file_name(&path);
            let bytes = cx
                .background_executor()
                .spawn(async move { super::tools::as_pdf(&path, &open) })
                .await;
            let _ = workspace.update_in(cx, |workspace, window, cx| {
                if workspace.dialogs.open() || !workspace.scope_is_current(&scope) {
                    return;
                }
                let bytes = match bytes {
                    Ok(bytes) => bytes,
                    Err(error) => return workspace.replace_failed(error, cx),
                };
                let pages = workspace
                    .session
                    .replace_source(scope.target.0, &name, &bytes);
                match pages {
                    Ok(pages) => {
                        let first = cx.new(|cx| InputState::new(window, cx).default_value("1"));
                        let exact = pages == scope.selected.len();
                        let replace = Replace {
                            scope,
                            name,
                            bytes,
                            pages,
                            first,
                        };
                        workspace.show_dialog(Dialog::Replace(replace), window, cx);
                        if exact {
                            workspace.replace_pages(window, cx);
                        }
                    }
                    Err(error) => workspace.replace_failed(error, cx),
                }
            });
        })
        .detach();
    }

    fn replace_failed(&mut self, error: impl std::fmt::Display, cx: &mut Context<Self>) {
        self.report_diagnostic(Diagnostic::new(
            key("replace-pages-error"),
            FluentArgs::new(),
            error,
        ));
        cx.notify();
    }

    fn scope_is_current(&self, scope: &Scope) -> bool {
        self.active == Some(scope.target.0)
            && self
                .session
                .get(scope.target.0)
                .is_some_and(|doc| doc.edit_generation() == scope.target.1)
    }

    /// Changes the pages in one step to undo, and keeps them selected.
    fn change_pages(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        let Some(
            Dialog::Crop(Crop { scope, .. })
            | Dialog::Resize(Resize { scope, .. })
            | Dialog::Replace(Replace { scope, .. }),
        ) = &self.dialogs.dialog
        else {
            return;
        };
        let (id, selected) = (scope.target.0, scope.selected.clone());
        if self.scope_is_current(scope) {
            if let Err(error) = self.session.apply(id, edit) {
                self.dialogs.error = Some(Diagnostic::new(
                    key("change-pages-error"),
                    FluentArgs::new(),
                    error,
                ));
                cx.notify();
                return;
            }
            self.refresh_edited_document(id, selected[0]);
            let doc = self.session.get(id).expect("edited document");
            self.organizer.keep_pages(doc, selected);
        }
        self.close_dialog(window, cx);
    }

    /// The page to crop, as it is shown, and the area that stays, in points.
    fn crop_area(&self, crop: &Crop, cx: &App) -> Option<([f32; 2], Option<[f32; 4]>)> {
        let doc = self.session.get(crop.scope.target.0)?;
        let page = doc.info.pages.get(crop.scope.selected[0])?;
        let size = [page.width, page.height];
        let margins = crop
            .margins
            .each_ref()
            .map(|margin| length(&margin.read(cx).value()));
        Some((size, area_from(margins, size)))
    }

    /// The picture that the dialog needs of the page to crop.
    pub(in crate::workspace) fn crop_request(&self, screen: f32) -> Option<RenderRequest> {
        let Some(Dialog::Crop(crop)) = &self.dialogs.dialog else {
            return None;
        };
        let page = crop.scope.selected[0];
        let info = self
            .session
            .get(crop.scope.target.0)?
            .info
            .pages
            .get(page)?;
        Some(RenderRequest {
            page,
            scale: picture_scale([info.width, info.height]) * screen,
            preview: true,
            ..Default::default()
        })
    }

    fn drag_crop(
        &mut self,
        bounds: Bounds<Pixels>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Dialog::Crop(crop)) = &self.dialogs.dialog else {
            return;
        };
        let Some((size, _)) = self.crop_area(crop, cx) else {
            return;
        };
        let Some(drag) = crop.drag.get() else {
            return;
        };
        let area = dragged(
            drag.grip,
            drag.area,
            drag.from,
            on_page(bounds, at, size),
            size,
        );
        let margins = crop.margins.clone();
        for (margin, value) in margins.iter().zip(margins_of(area, size)) {
            margin.update(cx, |margin, cx| {
                margin.set_value(written(value), window, cx)
            });
        }
        self.dialogs.error = None;
        cx.notify();
    }

    fn crop_picture(&self, crop: &Crop, p: Palette, window: &Window, cx: &Context<Self>) -> Div {
        let frame = div()
            .size(PICTURE)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center();
        let Some((size, area)) = self.crop_area(crop, cx) else {
            return frame;
        };
        let scale = picture_scale(size);
        let shown = area.unwrap_or([0., 0., size[0], size[1]]);
        let at = |points: f32| px(points * scale);
        let photo = self
            .page_cache
            .thumbnail(crop.scope.selected[0], scale * window.scale_factor());
        let shade = || div().absolute().bg(black().opacity(0.45));
        let [left, top, right, bottom] = shown;
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let drag = crop.drag.clone();
        let workspace = cx.weak_entity();
        frame.child(
            div()
                .id("pdf-crop-picture")
                .test_support()
                .relative()
                .w(at(size[0]))
                .h(at(size[1]))
                .bg(p.paper)
                .shadow_sm()
                .cursor(CursorStyle::Crosshair)
                .children(photo.map(|photo| img(photo).size_full()))
                .child(shade().left_0().right_0().top_0().h(at(top)))
                .child(
                    shade()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(at(size[1] - bottom)),
                )
                .child(
                    shade()
                        .left_0()
                        .w(at(left))
                        .top(at(top))
                        .h(at(bottom - top)),
                )
                .child(
                    shade()
                        .right_0()
                        .w(at(size[0] - right))
                        .top(at(top))
                        .h(at(bottom - top)),
                )
                .child(
                    div()
                        .absolute()
                        .left(at(left))
                        .top(at(top))
                        .w(at(right - left))
                        .h(at(bottom - top))
                        .border(metrics::LINE)
                        .border_color(p.accent_ink),
                )
                .on_mouse_down(MouseButton::Left, {
                    let (bounds, drag) = (bounds.clone(), drag.clone());
                    cx.listener(move |workspace, event: &MouseDownEvent, window, cx| {
                        if workspace.dialogs.busy.is_some() {
                            return;
                        }
                        let from = on_page(bounds.get(), event.position, size);
                        let near = f32::from(metrics::S8) / scale;
                        drag.set(Some(Drag {
                            grip: grip(shown, from, size, near),
                            from,
                            area: shown,
                        }));
                        // The fields show what the drag does, so none may be in use.
                        workspace.dialogs.focus.focus(window, cx);
                        cx.stop_propagation();
                    })
                })
                .child(
                    canvas(
                        move |area, _, _| bounds.set(area),
                        // A drag goes on outside the picture, up to the edges of the page.
                        move |area, (), window, _| {
                            window.on_mouse_event({
                                let drag = drag.clone();
                                move |event: &MouseMoveEvent, phase, window, cx| {
                                    if phase != DispatchPhase::Capture || drag.get().is_none() {
                                        return;
                                    }
                                    if event.pressed_button != Some(MouseButton::Left) {
                                        drag.set(None);
                                        return;
                                    }
                                    let _ = workspace.update(cx, |workspace, cx| {
                                        workspace.drag_crop(area, event.position, window, cx);
                                    });
                                }
                            });
                            window.on_mouse_event(move |_: &MouseUpEvent, _, _, _| drag.set(None));
                        },
                    )
                    .absolute()
                    .inset(Pixels::ZERO),
                ),
        )
    }

    pub(super) fn crop_body(
        &self,
        crop: &Crop,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let labels = [
            key("crop-left"),
            key("crop-top"),
            key("crop-right"),
            key("crop-bottom"),
        ];
        let fields = labels
            .into_iter()
            .zip(&crop.margins)
            .map(|(label, margin)| {
                div()
                    .flex()
                    .items_center()
                    .gap(metrics::S8)
                    .child(div().flex_1().child(tr(label)))
                    .child(
                        input(margin, cx)
                            .w(metrics::FORM_LABEL)
                            .aria_label(tr(label)),
                    )
            });
        div()
            .flex()
            .flex_col()
            .gap(metrics::S12)
            .child(
                div()
                    .flex()
                    .gap(metrics::S16)
                    .child(self.crop_picture(crop, p, window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .flex()
                            .flex_col()
                            .gap(metrics::S8)
                            .child(div().text_color(p.muted).child(tr("crop-description")))
                            .children(fields)
                            .child(
                                div().flex().justify_end().child(
                                    button("crop-reset", p, cx)
                                        .label_text(tr("crop-reset"), cx)
                                        .tooltip(tr("crop-reset-hint"))
                                        .on_click(cx.listener(|workspace, _, window, cx| {
                                            workspace.uncrop_pages(window, cx)
                                        })),
                                ),
                            ),
                    ),
            )
            .children(self.scope_choice(&crop.scope, cx))
            .child(div().text_color(p.muted).child(tr("crop-hidden")))
    }

    /// Which pages: asked only when there are others.
    fn scope_choice(&self, scope: &Scope, cx: &Context<Self>) -> Option<Div> {
        if scope.selected.len() == scope.count {
            return None;
        }
        let choice = |all: bool, id: &'static str, count: usize| {
            let mut args = FluentArgs::new();
            args.set("count", count);
            args.set("page", scope.selected[0] + 1);
            Radio::new(id)
                .label(tr_args(id, &args))
                .checked(scope.all == all)
                .on_change(cx.listener(move |workspace, _: &bool, _, cx| {
                    if let Some(
                        Dialog::Crop(Crop { scope, .. }) | Dialog::Resize(Resize { scope, .. }),
                    ) = &mut workspace.dialogs.dialog
                    {
                        scope.all = all;
                        workspace.dialogs.error = None;
                        cx.notify();
                    }
                }))
        };
        Some(
            div()
                .flex()
                .gap(metrics::S24)
                .child(choice(false, key("pages-selected"), scope.selected.len()))
                .child(choice(true, key("pages-all"), scope.count)),
        )
    }

    pub(super) fn crop_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Crop(crop)) = &self.dialogs.dialog else {
            return;
        };
        let margins = crop
            .margins
            .each_ref()
            .map(|margin| length(&margin.read(cx).value()));
        let [Some(left), Some(top), Some(right), Some(bottom)] = margins else {
            return self.dialog_hint(key("crop-invalid"), cx);
        };
        let margins = [left, top, right, bottom];
        if margins == [0.; 4] {
            return self.dialog_hint(key("crop-nothing"), cx);
        }
        let Some(doc) = self.session.get(crop.scope.target.0) else {
            return;
        };
        let boxes = match crop_boxes(&doc.info.pages, &crop.scope.pages(), margins) {
            Ok(boxes) => boxes,
            Err(page) => {
                let mut args = FluentArgs::new();
                args.set("page", page + 1);
                self.dialogs.error = Some(Diagnostic::new(key("crop-too-much"), args, ""));
                cx.notify();
                return;
            }
        };
        let mut edits: Vec<_> = boxes
            .into_iter()
            .map(|(pages, area)| Edit::SetPageBox {
                pages,
                which: PageBox::Crop,
                spec: BoxSpec::Rect(area),
            })
            .collect();
        let edit = if edits.len() == 1 {
            edits.remove(0)
        } else {
            Edit::Batch {
                label: "Crop pages".into(),
                edits,
            }
        };
        self.change_pages(edit, window, cx);
    }

    fn uncrop_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Crop(crop)) = &self.dialogs.dialog else {
            return;
        };
        let edit = Edit::SetPageBox {
            pages: crop.scope.pages(),
            which: PageBox::Crop,
            spec: BoxSpec::Remove,
        };
        self.change_pages(edit, window, cx);
    }

    pub(super) fn resize_body(&self, resize: &Resize, cx: &Context<Self>) -> Div {
        let paper = |paper: Option<usize>, id: ElementId, label: SharedString| {
            Radio::new(id)
                .label(label)
                .checked(resize.paper == paper)
                .on_change(cx.listener(move |workspace, _: &bool, _, cx| {
                    if let Some(Dialog::Resize(resize)) = &mut workspace.dialogs.dialog {
                        resize.paper = paper;
                        workspace.dialogs.error = None;
                        cx.notify();
                    }
                }))
        };
        let side = |state: &Entity<InputState>, label: &'static str| {
            input(state, cx)
                .w(metrics::FIELD_NAME_MIN_WIDTH)
                .disabled(resize.paper.is_some())
                .aria_label(tr(label))
        };
        let how = |fill: bool, id: &'static str| {
            Radio::new(id)
                .label(tr(id))
                .checked(resize.fill == fill)
                .on_change(cx.listener(move |workspace, _: &bool, _, cx| {
                    if let Some(Dialog::Resize(resize)) = &mut workspace.dialogs.dialog {
                        resize.fill = fill;
                        cx.notify();
                    }
                }))
        };
        div()
            .flex()
            .flex_col()
            .gap(metrics::S12)
            .child(div().flex().flex_wrap().gap(metrics::S16).children(
                PAPERS.iter().enumerate().map(|(index, (name, _))| {
                    paper(Some(index), ("resize-paper", index).into(), (*name).into())
                }),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics::S8)
                    .child(paper(None, "resize-custom".into(), tr("resize-custom")))
                    .child(side(&resize.width, key("resize-width")))
                    .child("×")
                    .child(side(&resize.height, key("resize-height"))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::S8)
                    .child(how(false, key("resize-fit")))
                    .child(how(true, key("resize-fill"))),
            )
            .children(self.scope_choice(&resize.scope, cx))
    }

    pub(super) fn resize_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Resize(resize)) = &self.dialogs.dialog else {
            return;
        };
        let size = match resize.paper {
            Some(paper) => Some(PAPERS[paper].1),
            None => length(&resize.width.read(cx).value())
                .zip(length(&resize.height.read(cx).value()))
                .map(|(width, height)| [f64::from(width), f64::from(height)])
                // What Acrobat opens: up to 200 inches a side.
                .filter(|size| size.iter().all(|side| (36. ..=14_400.).contains(side))),
        };
        let Some([width, height]) = size else {
            return self.dialog_hint(key("resize-invalid"), cx);
        };
        let edit = Edit::ScalePages {
            pages: resize.scope.pages(),
            request: ScaleRequest {
                width,
                height,
                mode: if resize.fill {
                    ScaleMode::Fill
                } else {
                    ScaleMode::Fit
                },
                // Paper turns with each page. A size in the fields is as it is written.
                orientation: if resize.paper.is_some() {
                    ScaleOrientation::Match
                } else {
                    ScaleOrientation::Exact
                },
                shared: Default::default(),
            },
        };
        self.change_pages(edit, window, cx);
    }

    pub(super) fn replace_body(&self, replace: &Replace, p: Palette, cx: &Context<Self>) -> Div {
        let mut args = FluentArgs::new();
        args.set("name", replace.name.clone());
        args.set("pages", replace.pages);
        args.set("count", replace.scope.selected.len());
        let body = div().flex().flex_col().gap(metrics::S12).child(tr_args(
            if replace.ready() {
                "replace-pages-more"
            } else {
                "replace-pages-fewer"
            },
            &args,
        ));
        if !replace.ready() {
            return body;
        }
        body.child(
            div()
                .flex()
                .items_center()
                .gap(metrics::S8)
                .child(div().flex_1().child(tr("replace-pages-first")))
                .child(
                    input(&replace.first, cx)
                        .w(metrics::FORM_LABEL)
                        .aria_label(tr("replace-pages-first")),
                ),
        )
        .child(div().text_color(p.muted).child(tr("replace-pages-keeps")))
    }

    pub(super) fn replace_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Dialog::Replace(replace)) = &self.dialogs.dialog else {
            return;
        };
        let pages = replace.scope.selected.clone();
        let first = replace.first.read(cx).value().trim().parse::<usize>();
        let last = (replace.pages + 1).saturating_sub(pages.len());
        let Some(first) = first.ok().filter(|first| (1..=last).contains(first)) else {
            let mut args = FluentArgs::new();
            args.set("last", last);
            self.dialogs.error = Some(Diagnostic::new(key("replace-pages-invalid"), args, ""));
            cx.notify();
            return;
        };
        let edit = Edit::ReplacePages {
            src_pages: (first - 1..first - 1 + pages.len()).collect(),
            pages,
            name: replace.name.clone(),
            bytes: replace.bytes.clone(),
        };
        self.change_pages(edit, window, cx);
    }
}

/// The same cut from each page, whatever its size and rotation. Pages alike share a
/// box. The error is the page of which nothing would be left.
pub(in crate::workspace) fn crop_boxes(
    infos: &[PageInfo],
    pages: &[usize],
    margins: [f32; 4],
) -> Result<Vec<(Vec<usize>, [f64; 4])>, usize> {
    let mut boxes = BTreeMap::<[u32; 4], Vec<usize>>::new();
    for &page in pages {
        let info = &infos[page];
        let area = area_from(margins.map(Some), [info.width, info.height]).ok_or(page)?;
        boxes
            .entry(info.view_rect_to_user(area).map(f32::to_bits))
            .or_default()
            .push(page);
    }
    let sides = |area: [u32; 4]| area.map(|side| f64::from(f32::from_bits(side)));
    Ok(boxes
        .into_iter()
        .map(|(area, pages)| (pages, sides(area)))
        .collect())
}

fn picture_scale(size: [f32; 2]) -> f32 {
    f32::from(PICTURE) / size[0].max(size[1]).max(1.)
}

/// A place in the picture in points of the page, never outside it.
fn on_page(bounds: Bounds<Pixels>, at: Point<Pixels>, size: [f32; 2]) -> [f32; 2] {
    let at = at - bounds.origin;
    [
        f32::from(at.x) / f32::from(bounds.size.width).max(1.) * size[0],
        f32::from(at.y) / f32::from(bounds.size.height).max(1.) * size[1],
    ]
}
