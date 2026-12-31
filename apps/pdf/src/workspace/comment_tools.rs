use pdfcraft_engine::{Edit, LineEnding, NoteIcon, Rgb, Shape};

use super::*;

use crate::{
    reader::PageSelection,
    tool::{CommentTool, SignatureTool},
};
#[cfg(all(target_os = "macos", feature = "layout-capture"))]
use pdfcraft_engine::Markup;

impl Workspace {
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn stage_comment_capture(&mut self, scene: &str, cx: &mut Context<Self>) -> bool {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return false;
        };
        let Some(page) = doc.info.pages.first() else {
            return false;
        };
        let view = [60., 100., 240., 142.];
        let rect = page.view_rect_to_user(view).map(f64::from);
        let at = page.view_to_user_f64(60., 100.);
        let (tool, shape) = match scene {
            "note" => (
                CommentTool::Note,
                Shape::Note {
                    at,
                    icon: NoteIcon::Note,
                },
            ),
            "rectangle" => (CommentTool::Rectangle, Shape::Rectangle { rect }),
            "oval" => (CommentTool::Oval, Shape::Oval { rect }),
            "arrow" => (
                CommentTool::Arrow,
                Shape::Line {
                    from: at,
                    to: page.view_to_user_f64(130., 135.),
                    start: LineEnding::None,
                    end: LineEnding::OpenArrow,
                },
            ),
            "ink" => (
                CommentTool::Ink,
                Shape::Ink {
                    strokes: vec![
                        [[60., 130.], [75., 145.], [120., 104.]]
                            .map(|[x, y]| page.view_to_user_f64(x, y))
                            .to_vec(),
                    ],
                },
            ),
            "text-box" => (
                CommentTool::TextBox,
                Shape::TextBox {
                    rect,
                    font_size: 12.,
                },
            ),
            "stamp" => {
                let stamp = pdfcraft_engine::StampKind::Approved;
                (
                    CommentTool::Stamp(stamp),
                    Shape::Stamp {
                        rect,
                        stamp,
                        by: None,
                    },
                )
            }
            "highlight" | "underline" | "strikeout" => {
                let kind = match scene {
                    "underline" => Markup::Underline,
                    "strikeout" => Markup::StrikeOut,
                    _ => Markup::Highlight,
                };
                let id = doc.id;
                let quads = vec![page.view_rect_to_quad([74., 80., 278., 96.])];
                self.window_state.ribbon = Ribbon::Comment;
                self.panel_pending = Some(Panel::Comments);
                self.zoom_pending = Some(Zoom::FitWidth);
                return self.annotate(id, 0, Shape::TextMarkup { kind, quads }, String::new(), cx);
            }
            _ => return false,
        };
        let id = doc.id;
        self.window_state.ribbon = Ribbon::Comment;
        self.panel_pending = Some(Panel::Comments);
        self.tool = Tool::Comment(tool);
        self.zoom_pending = Some(Zoom::FitWidth);
        self.annotate(id, 0, shape, tr("capture-comment").to_string(), cx)
    }

    pub(super) fn choose_comment_tool(
        &mut self,
        mode: CommentTool,
        lock: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return;
        };
        if !doc.allows_annotation() {
            return;
        }
        if let CommentTool::Markup(kind) = mode
            && !lock
            && self.active_text_selection().is_some()
        {
            self.mark_text(kind, cx);
            return;
        }
        self.show_panel(Panel::Comments, window, cx);
        self.arm_tool(Tool::Comment(mode), lock, window, cx);
        cx.notify();
    }

    pub(crate) fn cancel_reader_gesture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_note(window, cx);
        self.set_tool(Tool::Select);
        if let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) {
            tab.reader.clear_selection();
        }
        self.clear_comment_selection();
        self.content.clear_image_selection();
        self.forms.cancel_input();
        self.status = None;
        self.focus_reader(window, cx);
        cx.notify();
    }

    pub(crate) fn finish_page_gesture(
        &mut self,
        id: DocId,
        tool: Tool,
        region: PageSelection,
        stroke: Vec<[f32; 2]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tool != tool || self.active != Some(id) {
            return;
        }
        let Some(generation) = self.session.get(id).map(|doc| doc.edit_generation()) else {
            return;
        };
        let mut complete = false;
        match tool {
            Tool::Redact => self.mark_redaction(cx),
            Tool::FillForm if region.start == region.end => {
                complete = self.fill_form_gesture(id, region, window, cx);
            }
            Tool::Signature(kind) => {
                if kind == SignatureTool::Certificate {
                    self.complete_tool(true, cx);
                    self.sign_in_region(id, region, window, cx);
                    return;
                }
                self.sign_gesture(id, kind, region, cx);
            }
            Tool::EditText => {
                self.start_text_edit(region, window, cx);
                complete = self
                    .content
                    .inline_text(self.session.get(id).unwrap())
                    .is_some();
            }
            Tool::AddText => {
                self.start_added_text(region, window, cx);
                complete = self
                    .content
                    .inline_text(self.session.get(id).unwrap())
                    .is_some();
            }
            Tool::EditImage | Tool::ResizeImage => {
                complete = self.image_gesture(tool, region, cx);
            }
            Tool::Comment(CommentTool::Markup(_)) => return,
            Tool::Comment(mode) => {
                complete = self.place_comment(id, mode, region, stroke, window, cx);
            }
            _ => {}
        }
        if complete
            || self
                .session
                .get(id)
                .is_some_and(|doc| doc.edit_generation() != generation)
        {
            self.complete_tool(false, cx);
        }
    }

    fn place_comment(
        &mut self,
        id: DocId,
        mode: CommentTool,
        region: PageSelection,
        stroke: Vec<[f32; 2]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc) = self.session.get(id).filter(|doc| doc.allows_annotation()) else {
            return false;
        };
        let Some(info) = doc.info.pages.get(region.page) else {
            return false;
        };
        let user = |[x, y]: [f32; 2]| {
            info.view_to_user_f64(f64::from(x * info.width), f64::from(y * info.height))
        };
        let view = region.rect(info);
        let rect = info.view_rect_to_user(view).map(f64::from);
        let area = rect[2] > rect[0] && rect[3] > rect[1];
        let from = user(region.start);
        let to = user(region.end);
        let shape = match mode {
            CommentTool::Note if from == to => {
                return self.begin_comment_draft(
                    id,
                    region.page,
                    super::comments::DraftAction::New(Shape::Note {
                        at: from,
                        icon: NoteIcon::Note,
                    }),
                    "",
                    window,
                    cx,
                );
            }
            CommentTool::Rectangle if area => Shape::Rectangle { rect },
            CommentTool::Oval if area => Shape::Oval { rect },
            CommentTool::Arrow if from != to => Shape::Line {
                from,
                to,
                start: LineEnding::None,
                end: LineEnding::OpenArrow,
            },
            CommentTool::Ink if stroke.len() > 1 => Shape::Ink {
                strokes: vec![stroke.into_iter().map(user).collect()],
            },
            CommentTool::TextBox => {
                return self.begin_comment_draft(
                    id,
                    region.page,
                    super::comments::DraftAction::New(Shape::TextBox {
                        rect: if area {
                            rect
                        } else {
                            placement_rect(info, view, [180., 28.])
                        },
                        font_size: 12.,
                    }),
                    "",
                    window,
                    cx,
                );
            }
            CommentTool::Stamp(stamp) => {
                let by = (stamp.group() == pdfcraft_engine::StampGroup::Dynamic).then(|| {
                    self.session
                        .stamp_by_line(&cx.global::<shell::settings::Interface>().comment_author())
                });
                Shape::Stamp {
                    rect: if area {
                        rect
                    } else {
                        placement_rect(info, view, [144., 48.])
                    },
                    stamp,
                    by,
                }
            }
            _ => return false,
        };
        self.annotate(id, region.page, shape, String::new(), cx)
    }

    pub(super) fn style_selected_comment(
        &mut self,
        color: Option<Rgb>,
        opacity: Option<f64>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return;
        };
        let Some(annotation) = self
            .selected_comment(doc)
            .filter(|annotation| !annotation.locked)
        else {
            return;
        };
        let (id, page, index) = (doc.id, annotation.page, annotation.index);
        let edit = Edit::StyleAnnotation {
            page,
            index,
            color,
            opacity,
            width: None,
            endings: None,
        };
        self.edit_selected_comment(id, page, index, edit, cx);
    }
}

fn placement_rect(info: &pdfcraft_render::PageInfo, view: [f32; 4], size: [f32; 2]) -> [f64; 4] {
    let width = size[0].min(info.width);
    let height = size[1].min(info.height);
    let left = view[0].min(info.width - width);
    let top = view[1].min(info.height - height);
    info.view_rect_to_user([left, top, left + width, top + height])
        .map(f64::from)
}

#[cfg(all(target_os = "macos", feature = "layout-capture"))]
impl Workspace {
    pub(crate) fn stage_pass_two_frame(
        &mut self,
        frame: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<PlatformInput>> {
        if frame == 0 {
            self.choose_comment_tool(CommentTool::Ink, false, window, cx);
            return Some(Vec::new());
        }
        let frame = frame - 1;
        let id = self.active?;
        if frame == 7 {
            self.cancel_reader_gesture(window, cx);
            self.documents.get_id(id)?.reader.go_to(0);
            return Some(Vec::new());
        }
        if frame == 11 {
            self.documents.get_id(id)?.reader.go_to(0);
            return self.stage_form_capture("forms", cx).then(Vec::new);
        }
        if frame == 13 {
            return self.type_capture_form(window, cx).then(Vec::new);
        }
        if frame == 14 {
            return Some(
                ["tab", "escape"]
                    .into_iter()
                    .map(|key| {
                        PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: Keystroke::parse(key).unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        })
                    })
                    .collect(),
            );
        }
        let doc = self.session.get(id)?;
        let info = doc.info.pages.first()?;
        let reader = &self.documents.get_id(id)?.reader;
        let at = |point| reader.capture_point(info, point);
        let down = |position| {
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            })
        };
        let move_to = |position| {
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            })
        };
        let up = |position| {
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count: 1,
            })
        };
        let ink = [
            [260., 140.],
            [273., 151.],
            [287., 157.],
            [304., 145.],
            [317., 127.],
        ];
        let edge = |x| point(x, reader.capture_viewport().bottom() - px(3.));
        let selected_line = || {
            let text = self.page_cache.current_text(doc, 0)?;
            let range = text.find("second").into_iter().next()?;
            let glyph = |index: usize| {
                let [left, top, right, bottom] = text.glyphs.get(index)?.rect;
                Some(at([(left + right) / 2., (top + bottom) / 2.]))
            };
            Some((glyph(range.start)?, glyph(range.end - 1)?))
        };
        Some(match frame {
            0 => std::iter::once(down(at(ink[0])))
                .chain(ink[1..].iter().map(|&point| move_to(at(point))))
                .collect(),
            1 => vec![up(at(ink[4]))],
            2 => {
                let (start, end) = selected_line()?;
                vec![down(start), move_to(end), up(end)]
            }
            3 => {
                reader.capture_place_near_top(selected_line()?.0.y);
                vec![]
            }
            4 => {
                let (start, _) = selected_line()?;
                vec![down(start), move_to(edge(start.x))]
            }
            5 => vec![],
            6 => vec![up(edge(window.mouse_position().x))],
            8 => {
                let center = at([287., 147.]);
                vec![down(center), move_to(edge(center.x))]
            }
            9 => vec![],
            10 => vec![up(point(
                window.mouse_position().x,
                reader.capture_viewport().bottom() + px(4.),
            ))],
            12 => {
                let field = at([100., 145.]);
                vec![down(field), up(field)]
            }
            _ => return None,
        })
    }

    pub(crate) fn stage_interaction_frame(
        &mut self,
        frame: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<PlatformInput>> {
        let id = self.active?;
        let doc = self.session.get(id)?;
        let text = self.page_cache.current_text(doc, 0)?;
        let first = text.find("first").first()?.start;
        let last = text.find("second").first()?.end - 1;
        let info = doc.info.pages.first()?;
        let reader = &self.documents.get_id(id)?.reader;
        let point = |at| reader.capture_point(info, at);
        let glyph = |index: usize| {
            let [x, y, right, bottom] = text.glyphs.get(index)?.rect;
            Some(point([(x + right) / 2., (y + bottom) / 2.]))
        };
        let note = point([info.width * 0.62, info.height * 0.30]);
        let away = point([info.width * 0.40, info.height * 0.42]);
        let start = glyph(first)?;
        let end = glyph(last)?;
        let down = |position| {
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            })
        };
        let up = |position| {
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count: 1,
            })
        };
        let motion = PlatformInput::MouseMove(MouseMoveEvent {
            position: end,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        });
        let events = match frame {
            0 => {
                self.choose_comment_tool(CommentTool::Note, false, window, cx);
                vec![]
            }
            1 => vec![down(note), up(note)],
            2 => {
                self.type_capture_note(window, cx);
                vec![]
            }
            3 => vec![down(away), up(away)],
            4 => vec![down(start), motion, up(end)],
            5 => {
                self.cancel_reader_gesture(window, cx);
                self.choose_comment_tool(CommentTool::Markup(Markup::Highlight), false, window, cx);
                vec![]
            }
            6 => vec![down(start), motion],
            7 => vec![up(end)],
            _ => return None,
        };
        Some(events)
    }
}
