use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use super::*;
use crate::tool::Tool;

/// The most a drawn signature takes of a page, in points.
const PLACED: [f32; 2] = [150., 50.];

/// Where one draws a signature with as many strokes as it has.
#[derive(Default)]
pub(super) struct Pad {
    pub open: bool,
    strokes: Rc<RefCell<Vec<Vec<Point<Pixels>>>>>,
    drawing: Rc<Cell<bool>>,
}

impl Pad {
    fn is_empty(&self) -> bool {
        self.strokes.borrow().iter().all(|stroke| stroke.len() < 2)
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub fn draw(&self, stroke: &[[f32; 2]]) {
        let stroke = stroke.iter().map(|&[x, y]| point(px(x), px(y)));
        self.strokes.borrow_mut().push(stroke.collect());
    }

    /// The strokes in points of the page as it is displayed, from the left and
    /// around the middle of the signature.
    pub fn placed(&self) -> Option<Vec<Vec<[f32; 2]>>> {
        let strokes = self.strokes.borrow();
        let strokes: Vec<_> = strokes.iter().filter(|stroke| stroke.len() > 1).collect();
        let points = || strokes.iter().copied().flatten();
        let start = *points().next()?;
        let (low, high) = points().fold((start, start), |(low, high), at| {
            (low.min(at), high.max(at))
        });
        let size = high - low;
        let scale = (PLACED[0] / f32::from(size.x).max(1.))
            .min(PLACED[1] / f32::from(size.y).max(1.))
            .min(1.);
        let middle = low.y + size.y / 2.;
        let place = |at: &Point<Pixels>| {
            [
                f32::from(at.x - low.x) * scale,
                f32::from(at.y - middle) * scale,
            ]
        };
        Some(
            strokes
                .iter()
                .map(|stroke| stroke.iter().map(place).collect())
                .collect(),
        )
    }
}

impl Workspace {
    pub(super) fn signature_pad(&self, p: Palette, cx: &Context<Self>) -> Div {
        let pad = &self.signing.pad;
        let empty = pad.is_empty();
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let (strokes, drawing) = (pad.strokes.clone(), pad.drawing.clone());
        let press = {
            let (strokes, drawing, bounds) = (strokes.clone(), drawing.clone(), bounds.clone());
            cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                let at = event.position - bounds.get().origin;
                strokes.borrow_mut().push(vec![at]);
                drawing.set(true);
                cx.stop_propagation();
                cx.notify();
            })
        };
        let release = |drawing: Rc<Cell<bool>>| {
            cx.listener(move |_, _: &MouseUpEvent, _, cx| {
                if drawing.replace(false) {
                    cx.notify();
                }
            })
        };
        let (lifted, left) = (release(drawing.clone()), release(drawing.clone()));
        let moved = {
            let (strokes, bounds) = (strokes.clone(), bounds.clone());
            cx.listener(move |_, event: &MouseMoveEvent, _, cx| {
                if !drawing.get() {
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    drawing.set(false);
                    return;
                }
                let area = bounds.get();
                let at = event.position.max(&area.origin).min(&area.bottom_right());
                if let Some(stroke) = strokes.borrow_mut().last_mut() {
                    stroke.push(at - area.origin);
                }
                cx.notify();
            })
        };
        let ink = p.ink;
        div()
            .flex()
            .flex_col()
            .gap(metrics::S4)
            .child(
                div()
                    .id("pdf-signature-pad")
                    .test_support()
                    .relative()
                    .h(metrics::FORM_LABEL)
                    .rounded(metrics::RADIUS)
                    .border(metrics::SEPARATOR)
                    .border_color(p.border)
                    .bg(p.paper)
                    .overflow_hidden()
                    .cursor(CursorStyle::Crosshair)
                    .on_mouse_down(MouseButton::Left, press)
                    .on_mouse_move(moved)
                    .on_mouse_up(MouseButton::Left, lifted)
                    .on_mouse_up_out(MouseButton::Left, left)
                    .child(
                        canvas(
                            move |area, _, _| bounds.set(area),
                            move |area, (), window, _| {
                                for stroke in strokes.borrow().iter().filter(|line| line.len() > 1)
                                {
                                    let mut path = PathBuilder::stroke(metrics::S2);
                                    path.move_to(area.origin + stroke[0]);
                                    for &at in &stroke[1..] {
                                        path.line_to(area.origin + at);
                                    }
                                    if let Ok(path) = path.build() {
                                        window.paint_path(path, ink);
                                    }
                                }
                            },
                        )
                        .absolute()
                        .inset(Pixels::ZERO),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(metrics::S4)
                    .child(
                        button("pdf-clear-signature", p, cx)
                            .label_text(tr("pdf-clear-signature"), cx)
                            .disabled(empty)
                            .on_click(cx.listener(|workspace, _, _, cx| {
                                workspace.signing.pad.strokes.borrow_mut().clear();
                                if workspace.tool == Tool::Signature(SignatureTool::Draw) {
                                    workspace.set_tool(Tool::Select);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        primary_button("pdf-place-drawn-signature", p, cx)
                            .label_text(tr("pdf-place-drawn-signature"), cx)
                            .disabled(empty)
                            .on_click(cx.listener(|workspace, event: &ClickEvent, window, cx| {
                                workspace.begin_signature_placement(
                                    SignatureTool::Draw,
                                    event.click_count() == 1,
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
    }
}
