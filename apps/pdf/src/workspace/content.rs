use gpui_kit::{
    component::{
        Selectable as _,
        input::{InputState, MaskPattern, TextareaState},
    },
    prelude::*,
    *,
};
use pdfcraft_engine::{
    AddedText, BlockStyle, DocId, Document, Edit, EditNotice, FontFamily, TextAlign,
    block_overlapping,
};
use pdfcraft_render::PageInfo;
use shell::{
    icons::regular,
    l10n::key,
    metrics,
    palette::Palette,
    panels::tools,
    scrollbar::PanelList,
    widgets::{ButtonLabel as _, button, icon, primary_button},
};

use super::{Panel, Workspace};
use crate::{
    l10n::tr,
    reader::{InlineText, PageOutline, PageSelection},
    tool::Tool,
};

mod bates;
mod image;
mod replace;
use bates::BatesDraft;
use image::ImageTarget;
use replace::ReplaceDraft;

#[derive(Default)]
pub(super) struct PdfContent {
    text: Option<TextDraft>,
    image: Option<ImageTarget>,
    replace: Option<ReplaceDraft>,
    bates: Option<BatesDraft>,
    scroll: ScrollHandle,
}

struct TextDraft {
    doc: DocId,
    generation: u64,
    page: usize,
    origin: TextOrigin,
    view: [f32; 4],
    original: String,
    input: Entity<TextareaState>,
    size: Entity<InputState>,
    original_size: f64,
    bold: bool,
    italic: bool,
    family: Option<FontFamily>,
    style: BlockStyle,
}

enum TextOrigin {
    Existing(usize),
    Added,
}

#[derive(Clone, Copy)]
enum TextFormat {
    Font(FontFamily),
    Bold,
    Italic,
    Align(TextAlign),
    Color([f64; 3]),
}

impl TextDraft {
    fn new(
        doc: &Document,
        page: usize,
        origin: TextOrigin,
        view: [f32; 4],
        source: Option<&pdfcraft_engine::TextBlock>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let original = source.map_or_else(String::new, |block| block.editor_text.clone());
        let original_size = source.map_or(12., |block| block.size);
        let bold = source.is_some_and(|block| block.bold);
        let italic = source.is_some_and(|block| block.italic);
        let family = source
            .and_then(|block| {
                [
                    FontFamily::Helvetica,
                    FontFamily::Times,
                    FontFamily::Courier,
                ]
                .into_iter()
                .find(|family| family.base_font(bold, italic) == block.base_font)
            })
            .or_else(|| source.is_none().then(FontFamily::default));
        let size = cx.new(|cx| {
            InputState::new(window, cx)
                .mask_pattern(MaskPattern::None)
                .default_value(original_size.to_string())
        });

        let input = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx).auto_grow(1, 12);
            input.set_value(&original, window, cx);
            input
        });
        Self {
            doc: doc.id,
            generation: doc.edit_generation(),
            page,
            origin,
            view,
            original,
            input,
            size,
            original_size,
            bold,
            italic,
            family,
            style: BlockStyle::default(),
        }
    }

    fn set_format(&mut self, format: TextFormat) {
        match format {
            TextFormat::Font(family) => {
                self.family = Some(family);
                self.style.family = Some((family, self.bold, self.italic));
            }
            TextFormat::Bold => {
                self.bold = !self.bold;
                if self.style.family.is_some() {
                    self.style.family =
                        Some((self.family.unwrap_or_default(), self.bold, self.italic));
                } else {
                    self.style.bold = Some(self.bold);
                }
            }
            TextFormat::Italic => {
                self.italic = !self.italic;
                self.style.family = Some((self.family.unwrap_or_default(), self.bold, self.italic));
            }
            TextFormat::Align(align) => self.style.align = Some(align),
            TextFormat::Color(color) => self.style.color = Some(color),
        }
    }
}

pub(super) fn display_rect(page: &PageInfo, rect: [f64; 4]) -> [f32; 4] {
    let a = page.user_to_view_f64(rect[0], rect[1]);
    let b = page.user_to_view_f64(rect[2], rect[3]);
    [
        a[0].min(b[0]) as f32,
        a[1].min(b[1]) as f32,
        a[0].max(b[0]) as f32,
        a[1].max(b[1]) as f32,
    ]
}

impl PdfContent {
    pub(super) fn clear_image_selection(&mut self) {
        self.image = None;
    }

    pub(super) fn is_writing_in(&self, id: DocId) -> bool {
        self.text.as_ref().is_some_and(|draft| draft.doc == id)
    }

    pub(super) fn input_focused(&self, window: &Window, cx: &App) -> bool {
        self.bates
            .as_ref()
            .is_some_and(|draft| draft.input_focused(window, cx))
            || self
                .replace
                .as_ref()
                .is_some_and(|draft| draft.focused(window, cx))
            || self.text.as_ref().is_some_and(|draft| {
                draft
                    .input
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx)
                    || draft
                        .size
                        .read(cx)
                        .focus_handle(cx)
                        .contains_focused(window, cx)
            })
    }

    pub(super) fn inline_text(&self, doc: &Document) -> Option<InlineText<'_>> {
        let draft = self
            .text
            .as_ref()
            .filter(|draft| draft.doc == doc.id && draft.generation == doc.edit_generation())?;
        Some(InlineText {
            page: draft.page,
            view: draft.view,
            input: &draft.input,
        })
    }

    pub(super) fn image_outline(&self, doc: &Document) -> Option<PageOutline> {
        let target = self.image.filter(|target| target.valid(doc))?;
        let info = doc.info.pages.get(target.page)?;
        Some(PageOutline {
            page: target.page,
            view: display_rect(info, target.rect),
        })
    }

    pub(super) fn close_document(&mut self, id: DocId) {
        if self.text.as_ref().is_some_and(|draft| draft.doc == id) {
            self.text = None;
        }
        if self.bates.as_ref().is_some_and(|draft| draft.doc == id) {
            self.bates = None;
        }
        if self
            .replace
            .as_ref()
            .is_some_and(|draft| draft.document() == id)
        {
            self.replace = None;
        }
    }
}

impl Workspace {
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn stage_content_capture(
        &mut self,
        scene: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return false;
        };
        let Some(info) = doc.info.pages.first() else {
            return false;
        };
        let gesture = match scene {
            "edit-text" => {
                let Some(block) = doc
                    .text_blocks(0)
                    .into_iter()
                    .find(|block| !block.invisible)
                else {
                    return false;
                };
                let [left, top, right, bottom] = display_rect(info, block.rect);
                let at = [
                    (left + right) / (2. * info.width),
                    (top + bottom) / (2. * info.height),
                ];
                Some((
                    Tool::EditText,
                    PageSelection {
                        page: 0,
                        start: at,
                        end: at,
                    },
                ))
            }
            "add-text" => Some((
                Tool::AddText,
                PageSelection {
                    page: 0,
                    start: [0.15, 0.18],
                    end: [0.62, 0.23],
                },
            )),
            "edit-image" | "resize-image" => {
                let Some(image) = doc.page_images(0).into_iter().next() else {
                    return false;
                };
                let [left, top, right, bottom] = display_rect(info, image.rect);
                let at = [
                    (left + right) / (2. * info.width),
                    (top + bottom) / (2. * info.height),
                ];
                Some((
                    Tool::EditImage,
                    PageSelection {
                        page: 0,
                        start: at,
                        end: at,
                    },
                ))
            }
            "find-replace" => None,
            _ => return false,
        };
        self.window_state.ribbon = super::Ribbon::Edit;
        self.show_panel(Panel::Edit, window, cx);
        self.zoom_pending = Some(crate::reader::Zoom::FitWidth);
        if let Some((tool, region)) = gesture {
            self.select_tool(tool, window, cx);
            match tool {
                Tool::EditText => self.start_text_edit(region, window, cx),
                Tool::AddText => {
                    self.start_added_text(region, window, cx);
                    if let Some(draft) = &self.content.text {
                        draft.input.update(cx, |input, cx| {
                            input.set_value(tr("capture-comment").as_ref(), window, cx)
                        });
                    }
                }
                _ => {
                    self.image_gesture(tool, region, cx);
                    if scene == "resize-image" {
                        self.select_tool(Tool::ResizeImage, window, cx);
                    }
                }
            }
        } else {
            self.start_replace(window, cx);
        }
        true
    }

    pub(super) fn content_panel(
        &self,
        doc: &Document,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let draft = self
            .content
            .text
            .as_ref()
            .filter(|draft| draft.doc == doc.id);
        let editable = doc.allows_modification();
        let body = tools::panel()
            .id("pdf-content-controls")
            .when_some(draft, |body, draft| {
                body.child(self.text_style_controls(draft, p, cx)).child(
                    div()
                        .flex()
                        .gap(metrics::S4)
                        .child(
                            primary_button("pdf-apply-text", p, cx)
                                .label_text(tr("pdf-apply-text"), cx)
                                .on_click(cx.listener(|workspace, _, window, cx| {
                                    workspace.apply_text(window, cx)
                                })),
                        )
                        .child(
                            button("pdf-cancel-text", p, cx)
                                .label_text(tr("cancel"), cx)
                                .on_click(cx.listener(|workspace, _, window, cx| {
                                    workspace.cancel_text(window, cx)
                                })),
                        ),
                )
            })
            .when(draft.is_none() && editable, |body| {
                body.child(
                    tools::section(tr("pdf-tools-text"), p, cx)
                        .child(
                            tools::action("pdf-select-text", tr("pdf-select-text"), p, cx)
                                .tooltip(tr("pdf-select-text"))
                                .selected(self.tool == Tool::EditText)
                                .on_click(cx.listener(|workspace, event, window, cx| {
                                    workspace.edit_selected_text(
                                        shell::interaction::locks_tool(event),
                                        window,
                                        cx,
                                    )
                                })),
                        )
                        .child(
                            tools::action("pdf-add-text", tr("pdf-add-text"), p, cx)
                                .tooltip(tr("pdf-add-text"))
                                .selected(self.tool == Tool::AddText)
                                .on_click(cx.listener(|workspace, event, window, cx| {
                                    workspace.choose_content_tool(
                                        Tool::AddText,
                                        shell::interaction::locks_tool(event),
                                        window,
                                        cx,
                                    )
                                })),
                        )
                        .child(self.replace_controls(doc, p, cx)),
                )
                .child(self.image_controls(doc, p, cx))
                .child(
                    tools::section(tr("pdf-tools-page-marks"), p, cx)
                        .child(self.bates_controls(doc, p, cx)),
                )
            })
            .when(
                draft.is_none() && (editable || doc.allows_annotation()),
                |body| body.child(self.redaction_controls(doc, p, cx)),
            )
            .when(!editable, |body| {
                body.child(
                    div()
                        .text_color(p.muted)
                        .child(tr("pdf-tools-no-modification")),
                )
            });
        PanelList::new("pdf-content-scroll", body)
            .tracked(&self.content.scroll)
            .into_any_element()
    }

    pub(super) fn choose_content_tool(
        &mut self,
        tool: Tool,
        lock: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .active
            .and_then(|id| self.session.get(id))
            .is_some_and(|doc| doc.allows_modification())
        {
            self.show_panel(Panel::Edit, window, cx);
            self.arm_tool(tool, lock, window, cx);
            self.status = match tool {
                Tool::EditText => Some(tr("pdf-click-text")),
                Tool::AddText => Some(tr("pdf-drag-text-box")),
                _ => None,
            };
            cx.notify();
        }
    }

    pub(super) fn edit_selected_text(
        &mut self,
        lock: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.active else { return };
        let selection = self
            .documents
            .get_id(id)
            .and_then(|tab| tab.reader.selection());
        if !lock && let Some(region) = selection {
            self.start_text_edit(region, window, cx);
        } else {
            self.choose_content_tool(Tool::EditText, lock, window, cx);
        }
    }

    pub(super) fn start_text_edit(
        &mut self,
        region: PageSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self
            .active
            .and_then(|id| self.session.get(id))
            .filter(|doc| doc.allows_modification())
        else {
            return;
        };
        if self
            .content
            .text
            .as_ref()
            .is_some_and(|draft| draft.doc == doc.id)
        {
            return;
        }
        let Some(info) = doc.info.pages.get(region.page) else {
            return;
        };
        let view = region.rect(info);
        let hit = if region.start == region.end {
            [view[0] - 1., view[1] - 1., view[2] + 1., view[3] + 1.]
        } else {
            view
        };
        let blocks = doc.text_blocks(region.page);
        let user = info.view_rect_to_user(hit).map(f64::from);
        let Some(block) =
            block_overlapping(&blocks, user).filter(|&block| !blocks[block].invisible)
        else {
            self.status = Some(tr("pdf-edit-text-unavailable"));
            cx.notify();
            return;
        };
        let draft = TextDraft::new(
            doc,
            region.page,
            TextOrigin::Existing(block),
            display_rect(info, blocks[block].rect),
            Some(&blocks[block]),
            window,
            cx,
        );
        self.open_text_draft(draft, window, cx);
    }

    pub(super) fn start_added_text(
        &mut self,
        region: PageSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self
            .active
            .and_then(|id| self.session.get(id))
            .filter(|doc| doc.allows_modification())
        else {
            return;
        };
        if self
            .content
            .text
            .as_ref()
            .is_some_and(|draft| draft.doc == doc.id)
        {
            return;
        }
        let Some(info) = doc.info.pages.get(region.page) else {
            return;
        };
        let mut view = region.rect(info);
        if view[0] == view[2] {
            view[2] = (view[0] + 180.).min(info.width);
        }
        if view[1] == view[3] {
            view[3] = (view[1] + 18.).min(info.height);
        }
        let draft = TextDraft::new(doc, region.page, TextOrigin::Added, view, None, window, cx);
        self.open_text_draft(draft, window, cx);
    }

    fn open_text_draft(&mut self, draft: TextDraft, window: &mut Window, cx: &mut Context<Self>) {
        draft.input.read(cx).focus_handle(cx).focus(window, cx);
        self.content.text = Some(draft);
        self.status = None;
        cx.notify();
    }

    fn text_style_controls(&self, draft: &TextDraft, p: Palette, cx: &Context<Self>) -> Div {
        use gpui_kit::base::StepAction;

        let format = |format| {
            cx.listener(move |workspace, _, _, cx| {
                if let Some(draft) = workspace.content.text.as_mut() {
                    draft.set_format(format);
                    cx.notify();
                }
            })
        };
        let choose = |label: SharedString, value, selected| {
            button(label.clone(), p, cx)
                .label_text(label, cx)
                .selected(selected)
                .toggled(selected)
                .on_click(format(value))
        };
        let size = tr("pdf-text-size");
        tools::section(tr("pdf-tools-text-format"), p, cx)
            .child(tools::field(
                tr("pdf-tools-font"),
                tools::segments(
                    p,
                    [
                        (FontFamily::Helvetica, key("pdf-font-helvetica")),
                        (FontFamily::Times, key("pdf-font-times")),
                        (FontFamily::Courier, key("pdf-font-courier")),
                    ]
                    .map(|(font, label)| {
                        choose(
                            tr(label),
                            TextFormat::Font(font),
                            draft.family == Some(font),
                        )
                    }),
                ),
                p,
                cx,
            ))
            .child(tools::field(
                size.clone(),
                div()
                    .id("pdf-text-size")
                    .test_support()
                    .child(tools::number(
                        &draft.size,
                        size,
                        p,
                        cx,
                        |value, direction| {
                            let current = value
                                .parse::<f64>()
                                .ok()
                                .filter(|value| value.is_finite())?;
                            let next = match direction {
                                StepAction::Increment => (current + 1.).max(1.),
                                StepAction::Decrement if current > 1. => (current - 1.).max(1.),
                                StepAction::Decrement => return None,
                            };
                            Some(next.to_string())
                        },
                    )),
                p,
                cx,
            ))
            .child(tools::segments(
                p,
                [
                    choose(tr("pdf-text-bold"), TextFormat::Bold, draft.bold),
                    choose(tr("pdf-text-italic"), TextFormat::Italic, draft.italic),
                ],
            ))
            .child(tools::field(
                tr("pdf-tools-alignment"),
                tools::segments(
                    p,
                    [
                        (
                            TextAlign::Left,
                            key("pdf-text-left"),
                            regular::TEXT_ALIGN_LEFT,
                        ),
                        (
                            TextAlign::Center,
                            key("pdf-text-center"),
                            regular::TEXT_ALIGN_CENTER,
                        ),
                        (
                            TextAlign::Right,
                            key("pdf-text-right"),
                            regular::TEXT_ALIGN_RIGHT,
                        ),
                        (
                            TextAlign::Justify,
                            key("pdf-text-justify"),
                            regular::TEXT_ALIGN_JUSTIFY,
                        ),
                    ]
                    .map(|(align, name, glyph)| {
                        let selected = draft.style.align == Some(align);
                        button(name, p, cx)
                            .accessibility_label(tr(name))
                            .tooltip(tr(name))
                            .child(icon(glyph, metrics::ICON, p.ink))
                            .selected(selected)
                            .toggled(selected)
                            .on_click(format(TextFormat::Align(align)))
                    }),
                ),
                p,
                cx,
            ))
            .child(tools::field(
                tr("pdf-tools-colour"),
                tools::segments(
                    p,
                    [
                        ([0., 0., 0.], key("pdf-text-black")),
                        ([0.8, 0.1, 0.1], key("pdf-text-red")),
                        ([0.1, 0.3, 0.7], key("pdf-text-blue")),
                    ]
                    .map(|(color @ [r, g, b], label)| {
                        tools::swatch(
                            label,
                            tr(label),
                            Rgba {
                                r: r as f32,
                                g: g as f32,
                                b: b as f32,
                                a: 1.,
                            }
                            .into(),
                            draft.style.color == Some(color),
                            p,
                            cx,
                        )
                        .on_click(format(TextFormat::Color(color)))
                    }),
                ),
                p,
                cx,
            ))
    }

    fn apply_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.content.text.as_ref() else {
            return;
        };
        if self.active != Some(draft.doc)
            || self
                .session
                .get(draft.doc)
                .is_none_or(|doc| doc.edit_generation() != draft.generation)
        {
            self.status = Some(tr("pdf-text-target-changed"));
            cx.notify();
            return;
        }
        let text = draft.input.read(cx).value().to_string();
        let size = draft.size.read(cx).value().trim().parse::<f64>().ok();
        let Some(size) = size.filter(|size| size.is_finite() && *size > 0.) else {
            self.status = Some(tr("pdf-text-size-invalid"));
            cx.notify();
            return;
        };
        let mut style = draft.style.clone();
        style.size = (size != draft.original_size).then_some(size);
        let (doc, page) = (draft.doc, draft.page);
        let edit = match draft.origin {
            TextOrigin::Existing(block) => {
                if text == draft.original && style == BlockStyle::default() {
                    self.cancel_text(window, cx);
                    return;
                }
                Edit::EditTextBlock {
                    page,
                    block,
                    text,
                    style,
                }
            }
            TextOrigin::Added => {
                if text.is_empty() {
                    self.cancel_text(window, cx);
                    return;
                }
                Edit::AddText {
                    page,
                    text: AddedText {
                        rect: draft.view.map(f64::from),
                        text,
                        family: draft.family.unwrap_or_default(),
                        bold: draft.bold,
                        italic: draft.italic,
                        size,
                        color: style.color.unwrap_or([0.; 3]),
                        align: style.align.unwrap_or_default(),
                        ..Default::default()
                    },
                }
            }
        };
        if self.apply_edit(doc, edit, page, cx) {
            if self.session.get(doc).is_some_and(|doc| {
                doc.edit_notices
                    .iter()
                    .any(|notice| matches!(notice, EditNotice::Undrawn(_)))
            }) {
                self.status = Some(tr("pdf-text-missing-glyphs"));
            }
            self.cancel_text(window, cx);
        }
    }

    fn cancel_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.content.text = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn cancel_content_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.content.text = None;
        self.content.replace = None;
        self.content.bates = None;
        self.select_tool(Tool::Select, window, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }
}
