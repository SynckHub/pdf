use fluent_bundle::FluentArgs;
use pdfcraft_engine::{FontFamily, Shape, SignatureImage};

use super::*;
use crate::{
    reader::PageSelection,
    tool::{SignatureTool, Tool},
};

impl Workspace {
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(in crate::workspace) fn stage_sign_capture(
        &mut self,
        scene: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.stage_certificate_capture(scene, window, cx) {
            return true;
        }
        let kind = match scene {
            "signature" => SignatureTool::Typed,
            "initials" => SignatureTool::Initials,
            "drawn-signature" => SignatureTool::Draw,
            "image-signature" => SignatureTool::Image,
            "signature-date" => SignatureTool::Date,
            _ => return false,
        };
        let Some(id) = self.active else { return false };
        self.show_panel(Panel::Sign, window, cx);
        self.zoom_pending = Some(crate::reader::Zoom::FitWidth);
        self.signing.typed = Some(cx.new(|cx| {
            let sample = if kind == SignatureTool::Initials {
                tr("capture-initials")
            } else {
                tr("capture-signer")
            };
            InputState::new(window, cx).default_value(sample)
        }));
        if kind == SignatureTool::Image {
            let image = include_bytes!("../../../tests/fixtures/picture.png");
            self.signing.image = SignatureImage::from_bytes(image).ok();
        }
        self.tool = Tool::Signature(kind);
        let at = [0.2, 0.2];
        let region = PageSelection {
            page: 0,
            start: at,
            end: at,
        };
        self.signing
            .pad
            .draw(&[[0., 50.], [40., 0.], [60., 60.], [140., 30.]]);
        self.sign_gesture(id, kind, region, cx);
        true
    }

    pub(super) fn fill_sign_controls(&self, doc: &Document, p: Palette, cx: &Context<Self>) -> Div {
        let allowed = doc.allows_annotation();
        let way = |mode: SignatureTool, glyph| {
            let label = mode.label();
            way_to_sign(label, glyph, tr(label), p, cx)
                .disabled(!allowed)
                .selected(self.tool == Tool::Signature(mode))
                .on_click(
                    cx.listener(move |workspace, event: &ClickEvent, window, cx| {
                        workspace.begin_signature_placement(
                            mode,
                            event.click_count() == 1,
                            window,
                            cx,
                        );
                    }),
                )
        };
        let placing =
            matches!(self.tool, Tool::Signature(tool) if tool != SignatureTool::Certificate);
        tools::section(tr("pdf-type-signature"), p, cx)
            .gap(metrics::S6)
            .children(self.signing.typed.as_ref().map(|state| {
                input(state, cx)
                    .accessibility_id("pdf-typed-signature")
                    .aria_label(tr("pdf-signature-name"))
            }))
            .child(way(SignatureTool::Typed, regular::TEXT_T))
            .child(way(SignatureTool::Initials, regular::EDIT))
            .child(
                way_to_sign(
                    "pdf-draw-signature",
                    regular::INK_STROKE,
                    tr("pdf-draw-signature"),
                    p,
                    cx,
                )
                .disabled(!allowed)
                .toggled(self.signing.pad.open)
                .on_click(cx.listener(|workspace, _, _, cx| {
                    workspace.signing.pad.open = !workspace.signing.pad.open;
                    if workspace.tool == Tool::Signature(SignatureTool::Draw) {
                        workspace.set_tool(Tool::Select);
                    }
                    cx.notify();
                })),
            )
            .when(allowed && self.signing.pad.open, |body| {
                body.child(self.signature_pad(p, cx))
            })
            .child(
                way_to_sign(
                    "choose-signature-image",
                    regular::IMAGE,
                    tr("choose-signature-image"),
                    p,
                    cx,
                )
                .disabled(!allowed)
                .on_click(cx.listener(|workspace, _, window, cx| {
                    workspace.choose_signature_image(window, cx)
                })),
            )
            .when(self.signing.image.is_some(), |body| {
                body.child(way(SignatureTool::Image, regular::IMAGE))
            })
            .child(way(SignatureTool::Date, regular::CALENDAR))
            .when(placing, |body| {
                body.child(hint("pdf-click-signature-position", p, cx))
            })
    }

    /// Takes the tool that places a signature. With `toggle`, one already in
    /// hand is put down.
    pub(super) fn begin_signature_placement(
        &mut self,
        kind: SignatureTool,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let allowed = self
            .active
            .and_then(|id| self.session.get(id))
            .is_some_and(|doc| {
                if kind == SignatureTool::Certificate {
                    doc.allows_form_filling()
                } else {
                    doc.allows_annotation()
                }
            });
        if !allowed {
            return;
        }
        if toggle && self.tool == Tool::Signature(kind) {
            self.status = None;
            self.select_tool(Tool::Select, window, cx);
            return;
        }
        if matches!(kind, SignatureTool::Typed | SignatureTool::Initials)
            && self.signature_name(kind, cx).is_none()
        {
            self.set_tool(Tool::Select);
            self.status = Some(tr("pdf-signature-name-error"));
            self.focus_signature_name(window, cx);
            cx.notify();
            return;
        }
        self.arm_tool(Tool::Signature(kind), false, window, cx);
        self.status = Some(tr(match kind {
            SignatureTool::Certificate => "pdf-signature-region-required",
            _ => "pdf-click-signature-position",
        }));
        cx.notify();
    }

    /// The name to write, or the first letters of its words.
    fn signature_name(&self, kind: SignatureTool, cx: &App) -> Option<String> {
        let name = self.signing.typed.as_ref()?.read(cx).value();
        let name = name.trim();
        let words = name.split_whitespace();
        let name = if kind == SignatureTool::Initials && words.clone().count() > 1 {
            words.filter_map(|word| word.chars().next()).collect()
        } else {
            name.to_owned()
        };
        (!name.is_empty() && !sign_name_invalid(&name)).then_some(name)
    }

    pub(in crate::workspace) fn sign_gesture(
        &mut self,
        id: DocId,
        kind: SignatureTool,
        region: PageSelection,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.session.get(id).filter(|doc| doc.allows_annotation()) else {
            return;
        };
        let Some(info) = doc.info.pages.get(region.page) else {
            return;
        };
        let to_user = |[x, y]: [f32; 2]| {
            info.view_to_user_f64(f64::from(x * info.width), f64::from(y * info.height))
        };
        let at = to_user(region.start);
        let page = region.page;
        let rotation = i64::from(info.rotation);
        let shape = match kind {
            SignatureTool::Certificate => return,
            SignatureTool::Typed | SignatureTool::Initials => {
                let Some(name) = self.signature_name(kind, cx) else {
                    self.status = Some(tr("pdf-signature-name-error"));
                    cx.notify();
                    return;
                };
                let initials = kind == SignatureTool::Initials;
                let [left, bottom, right, top] = pdfcraft_engine::script_outline(&name).bounds();
                let height = (if initials { 24.0_f64 } else { 32.0_f64 })
                    .min(150.0 * (top - bottom).max(0.1) / (right - left).max(0.01));
                let Some(shape) =
                    pdfcraft_engine::typed_signature_shape(at, &name, height, rotation)
                else {
                    self.status = Some(tr("pdf-signature-name-error"));
                    cx.notify();
                    return;
                };
                if initials {
                    let edit = Edit::Batch {
                        label: tr("pdf-initials-tool").to_string(),
                        edits: vec![signature_edit(page, shape, String::new(), cx)],
                    };
                    self.apply_edit(id, edit, page, cx);
                    return;
                }
                shape
            }
            SignatureTool::Draw => {
                let Some(strokes) = self.signing.pad.placed() else {
                    return;
                };
                let [left, middle] = [region.start[0] * info.width, region.start[1] * info.height];
                let place = |[x, y]: [f32; 2]| {
                    info.view_to_user_f64((left + x).into(), (middle + y).into())
                };
                Shape::Signature {
                    strokes: strokes
                        .into_iter()
                        .map(|stroke| stroke.into_iter().map(place).collect())
                        .collect(),
                }
            }
            SignatureTool::Date => {
                let date = match self.session.today_text_for_pdf(None, None) {
                    Ok(date) => date,
                    Err(error) => {
                        let mut args = FluentArgs::new();
                        args.set("error", error);
                        self.status = Some(tr_args("edit-error", &args));
                        cx.notify();
                        return;
                    }
                };
                let font_size = 12.;
                let width = FontFamily::Helvetica.width(&date, font_size, false, false) + 8.;
                let [x, y] = region.start;
                let left = x * info.width;
                let top = y * info.height;
                let rect = info
                    .view_rect_to_user([
                        left,
                        top,
                        (left + width as f32).min(info.width),
                        (top + 18.).min(info.height),
                    ])
                    .map(f64::from);
                let edit = signature_edit(page, Shape::Typewriter { rect, font_size }, date, cx);
                self.apply_edit(id, edit, page, cx);
                return;
            }
            SignatureTool::Image => {
                if let Some(edit) = self.signing.image.as_ref().and_then(|image| {
                    image.edit(
                        page,
                        info,
                        at,
                        false,
                        &cx.global::<Interface>().comment_author(),
                    )
                }) {
                    self.apply_edit(id, edit, page, cx);
                }
                return;
            }
        };
        self.apply_edit(id, signature_edit(page, shape, String::new(), cx), page, cx);
    }

    fn choose_signature_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.active;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("choose-signature-image")),
        });
        cx.spawn_in(window, async move |workspace, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let source = path.clone();
            let result: gpui_kit::Result<_> = cx
                .background_executor()
                .spawn(async move { Ok(SignatureImage::read(fs::File::open(source)?)?) })
                .await;
            let _ = workspace.update_in(cx, |workspace, window, cx| {
                if workspace.active != id {
                    return;
                }
                match result {
                    Ok(image) => {
                        workspace.signing.image = Some(image);
                        workspace.begin_signature_placement(
                            SignatureTool::Image,
                            false,
                            window,
                            cx,
                        );
                    }
                    Err(error) => {
                        workspace.report_path_error(&path, error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

fn signature_edit(page: usize, shape: Shape, contents: String, cx: &App) -> Edit {
    Edit::AddAnnotation(NewAnnotation {
        page,
        style: Style::default_for(&shape),
        shape,
        contents,
        author: cx.global::<Interface>().comment_author(),
    })
}
