use super::*;
use crate::{reader::PageSelection, tool::Tool};

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct AnnotationOutline {
    pub page: usize,
    pub view: [f32; 4],
    resizable: bool,
    endpoints: Option<[[f32; 2]; 2]>,
}

impl AnnotationOutline {
    pub(crate) fn handles(self) -> impl Iterator<Item = (Handle, [f32; 2])> {
        [[0, 1], [2, 1], [0, 3], [2, 3]]
            .into_iter()
            .filter(move |_| self.resizable)
            .map(move |[x, y]| (Handle::Corner([x, y]), [self.view[x], self.view[y]]))
            .chain(
                self.endpoints
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(index, point)| (Handle::Endpoint(index), point)),
            )
    }

    pub(super) fn of(doc: &Document, annotation: &Annotation) -> Option<Self> {
        let info = doc.info.pages.get(annotation.page)?;
        let editable = doc.allows_annotation() && !annotation.locked;
        let endpoints = match annotation.points.as_slice() {
            [a, b] if editable && annotation.subtype == "Line" => {
                Some([*a, *b].map(|[x, y]| info.user_to_view(x, y)))
            }
            _ => None,
        };
        Some(Self {
            endpoints,
            page: annotation.page,
            view: crate::workspace::content::display_rect(
                info,
                annotation.shown_rect(info.rotation).map(f64::from),
            ),
            resizable: editable
                && matches!(
                    annotation.subtype.as_str(),
                    "Square" | "Circle" | "FreeText" | "Stamp" | "Ink"
                ),
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Handle {
    Corner([usize; 2]),
    Endpoint(usize),
}

#[derive(Clone, Copy)]
pub(crate) struct AnnotationHit {
    generation: u64,
    index: usize,
    outline: AnnotationOutline,
    handle: Option<Handle>,
    movable: bool,
}

impl AnnotationHit {
    pub(crate) fn can_drag(self) -> bool {
        self.movable || self.handle.is_some()
    }

    pub(crate) fn cursor(self, swap_axes: bool, dragging: bool) -> CursorStyle {
        if let Some(Handle::Corner([x, y])) = self.handle {
            if ((x == 0) == (y == 1)) ^ swap_axes {
                CursorStyle::ResizeUpLeftDownRight
            } else {
                CursorStyle::ResizeUpRightDownLeft
            }
        } else if matches!(self.handle, Some(Handle::Endpoint(_))) {
            CursorStyle::Crosshair
        } else if self.movable {
            if dragging {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            }
        } else {
            CursorStyle::PointingHand
        }
    }

    pub(crate) fn outline(self) -> AnnotationOutline {
        self.outline
    }

    pub(crate) fn preview(self, delta: [f32; 2]) -> Option<AnnotationOutline> {
        let mut outline = self.outline;
        let view = &mut outline.view;
        let [dx, dy] = delta;
        if let Some(Handle::Corner([x, y])) = self.handle {
            view[x] = if x == 0 {
                (view[x] + dx).min(view[2] - 1.)
            } else {
                (view[x] + dx).max(view[0] + 1.)
            };
            view[y] = if y == 1 {
                (view[y] + dy).min(view[3] - 1.)
            } else {
                (view[y] + dy).max(view[1] + 1.)
            };
        } else if let Some(Handle::Endpoint(index)) = self.handle {
            let at = &mut outline.endpoints.as_mut()?[index];
            *at = [at[0] + dx, at[1] + dy];
        } else if self.movable {
            *view = [view[0] + dx, view[1] + dy, view[2] + dx, view[3] + dy];
            if let Some(points) = &mut outline.endpoints {
                for at in points {
                    *at = [at[0] + dx, at[1] + dy];
                }
            }
        } else {
            return None;
        }
        Some(outline)
    }
}

impl Workspace {
    pub(crate) fn clear_page_annotation(&mut self, cx: &mut Context<Self>) {
        if self.comments.selected.is_some() {
            self.clear_comment_selection();
            cx.notify();
        }
    }

    pub(in crate::workspace) fn clear_comment_selection(&mut self) {
        self.comments.selected = None;
        self.comments.expanded = false;
    }

    pub(super) fn set_comment_selection(
        &mut self,
        id: DocId,
        generation: u64,
        page: usize,
        index: usize,
    ) {
        self.comments.selected = Some((id, generation, format!("{page}:{index}")));
        self.comments.expanded = true;
        self.comments.reveal.set(true);
    }

    pub(in crate::workspace) fn comment_outline(
        &self,
        doc: &Document,
    ) -> Option<AnnotationOutline> {
        AnnotationOutline::of(doc, self.selected_comment(doc)?)
    }

    pub(crate) fn annotation_hit(
        &self,
        id: DocId,
        page: usize,
        at: [f32; 2],
        tolerance: f32,
    ) -> Option<AnnotationHit> {
        let doc = self.session.get(id)?;
        let info = doc.info.pages.get(page)?;
        if let Some(selected) = self.selected_comment(doc)
            && selected.page == page
            && let Some(outline) = AnnotationOutline::of(doc, selected)
            && let Some((handle, _)) = outline
                .handles()
                .find(|&(_, [x, y])| (x - at[0]).abs().max((y - at[1]).abs()) <= tolerance)
        {
            return Some(AnnotationHit {
                generation: doc.edit_generation(),
                index: selected.index,
                outline,
                handle: Some(handle),
                movable: true,
            });
        }
        doc.info
            .annotations
            .iter()
            .rev()
            .filter(|a| a.page == page && a.is_comment() && !a.grouped)
            .find_map(|annotation| {
                let outline = AnnotationOutline::of(doc, annotation)?;
                let contains = |[left, top, right, bottom]: [f32; 4]| {
                    (left..=right).contains(&at[0]) && (top..=bottom).contains(&at[1])
                };
                let hit = if annotation.quads.is_empty() {
                    contains(outline.view)
                } else {
                    annotation.quads.iter().any(|quad| {
                        let points = std::array::from_fn::<_, 4, _>(|i| {
                            info.user_to_view(quad[2 * i], quad[2 * i + 1])
                        });
                        contains(points.into_iter().fold(
                            [
                                f32::INFINITY,
                                f32::INFINITY,
                                f32::NEG_INFINITY,
                                f32::NEG_INFINITY,
                            ],
                            |[l, t, r, b], [x, y]| [l.min(x), t.min(y), r.max(x), b.max(y)],
                        ))
                    })
                };
                hit.then(|| AnnotationHit {
                    generation: doc.edit_generation(),
                    index: annotation.index,
                    outline,
                    handle: None,
                    movable: doc.allows_annotation() && !annotation.locked,
                })
            })
    }

    pub(crate) fn select_annotation(
        &mut self,
        id: DocId,
        hit: AnnotationHit,
        cx: &mut Context<Self>,
    ) {
        self.set_comment_selection(id, hit.generation, hit.outline.page, hit.index);
        cx.notify();
    }

    pub(crate) fn finish_annotation(
        &mut self,
        id: DocId,
        hit: AnnotationHit,
        region: PageSelection,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self
            .session
            .get(id)
            .filter(|doc| doc.edit_generation() == hit.generation)
        else {
            return;
        };
        let page = hit.outline.page;
        let index = hit.index;
        let Some(info) = doc.info.pages.get(page) else {
            return;
        };
        if region.start == region.end {
            let Some(annotation) = self.selected_comment(doc) else {
                return;
            };
            let is_mark = !annotation.quads.is_empty() && annotation.subtype != "Redact";
            let edits = click_count == 2 && annotation.subtype == "Text" && !annotation.locked;
            let initial = edits.then(|| annotation.contents.clone().unwrap_or_default());
            if is_mark {
                self.show_panel(Panel::Comments, window, cx);
            }
            if let Some(initial) = initial {
                self.begin_comment_draft(
                    id,
                    page,
                    DraftAction::ChangeNote(index),
                    &initial,
                    window,
                    cx,
                );
            }
            return;
        }
        let delta = [
            (region.end[0] - region.start[0]) * info.width,
            (region.end[1] - region.start[1]) * info.height,
        ];
        let edit = match hit.handle {
            Some(Handle::Corner(_)) => {
                let Some(preview) = hit
                    .preview(delta)
                    .filter(|preview| preview.view != hit.outline.view)
                else {
                    return;
                };
                Edit::ResizeAnnotation {
                    page,
                    index,
                    rect: info.view_rect_to_user(preview.view).map(f64::from),
                }
            }
            Some(Handle::Endpoint(_)) => {
                let Some(points) = hit.preview(delta).and_then(|preview| preview.endpoints) else {
                    return;
                };
                Edit::ReshapeAnnotation {
                    page,
                    index,
                    points: points
                        .into_iter()
                        .map(|[x, y]| info.view_to_user_f64(f64::from(x), f64::from(y)))
                        .collect(),
                }
            }
            None if hit.movable => {
                let [x, y] = info.view_to_user_f64(0., 0.);
                let [end_x, end_y] =
                    info.view_to_user_f64(f64::from(delta[0]), f64::from(delta[1]));
                Edit::MoveAnnotation {
                    page,
                    index,
                    dx: end_x - x,
                    dy: end_y - y,
                }
            }
            None => return,
        };
        self.edit_selected_comment(id, page, index, edit, cx);
    }

    pub(in crate::workspace) fn annotation_key(
        &mut self,
        key: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tool != Tool::Select {
            return false;
        }
        let Some(doc) = self
            .active
            .and_then(|id| self.session.get(id))
            .filter(|doc| doc.allows_annotation())
        else {
            return false;
        };
        let Some(annotation) = self.selected_comment(doc).filter(|a| !a.locked) else {
            return false;
        };
        let (id, page, index) = (doc.id, annotation.page, annotation.index);
        let direction = match key {
            "backspace" | "delete" if doc.annotation_deletable(page, index) => {
                if self.apply_edit(id, Edit::DeleteAnnotation { page, index }, page, cx) {
                    self.clear_comment_selection();
                }
                return true;
            }
            "left" => [-1., 0.],
            "right" => [1., 0.],
            "up" => [0., -1.],
            "down" => [0., 1.],
            _ => return false,
        };
        let info = &doc.info.pages[page];
        let [x, y] = info.view_to_user_f64(0., 0.);
        let [dx, dy] = self
            .documents
            .get_id(id)
            .map_or(direction, |tab| tab.reader.view_direction(direction));
        let [end_x, end_y] = info.view_to_user_f64(dx, dy);
        self.edit_selected_comment(
            id,
            page,
            index,
            Edit::MoveAnnotation {
                page,
                index,
                dx: end_x - x,
                dy: end_y - y,
            },
            cx,
        );
        true
    }
}
