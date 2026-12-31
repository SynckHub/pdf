use pdfcraft_engine::ImageEdit;

use super::*;
use crate::{reader::PageSelection, tool::Tool};

#[derive(Clone, Copy)]
pub(super) struct ImageTarget {
    doc: DocId,
    generation: u64,
    pub(super) page: usize,
    index: usize,
    pub(super) rect: [f64; 4],
}

impl ImageTarget {
    pub(super) fn valid(self, doc: &Document) -> bool {
        self.doc == doc.id && self.generation == doc.edit_generation() && doc.allows_modification()
    }
}

impl Workspace {
    pub(super) fn image_controls(&self, doc: &Document, p: Palette, cx: &Context<Self>) -> Div {
        use gpui_kit::component::Selectable as _;
        let selected = self.content.image.is_some_and(|target| target.valid(doc));
        let tool = |mode, label| {
            tools::action(label, tr(label), p, cx)
                .tooltip(tr(label))
                .selected(self.tool == mode)
                .on_click(cx.listener(move |workspace, event, window, cx| {
                    workspace.arm_tool(mode, shell::interaction::locks_tool(event), window, cx)
                }))
        };
        tools::section(tr("pdf-tools-images"), p, cx)
            .child(tool(Tool::EditImage, "edit-image-tool"))
            .when(selected, |body| {
                body.child(tool(Tool::ResizeImage, "resize-image-tool"))
                    .child(
                        tools::action("replace-page-image", tr("replace-page-image"), p, cx)
                            .tooltip(tr("replace-page-image"))
                            .on_click(cx.listener(|workspace, _, window, cx| {
                                workspace.replace_page_image(window, cx)
                            })),
                    )
                    .child(
                        tools::action("delete-page-image", tr("delete-page-image"), p, cx)
                            .tooltip(tr("delete-page-image"))
                            .on_click(cx.listener(|workspace, _, _, cx| {
                                if let Some(target) = workspace.content.image {
                                    workspace.apply_image_edit(target, ImageEdit::Delete, cx);
                                }
                            })),
                    )
            })
    }

    pub(in crate::workspace) fn image_gesture(
        &mut self,
        mode: Tool,
        region: PageSelection,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc) = self
            .active
            .and_then(|id| self.session.get(id))
            .filter(|doc| doc.allows_modification())
        else {
            return false;
        };
        let Some(info) = doc.info.pages.get(region.page) else {
            return false;
        };
        let user = |[x, y]: [f32; 2]| {
            info.view_to_user_f64(f64::from(x * info.width), f64::from(y * info.height))
        };
        let from = user(region.start);
        if mode == Tool::ResizeImage {
            let Some(target) = self
                .content
                .image
                .filter(|target| target.valid(doc) && target.page == region.page)
            else {
                return false;
            };
            let rect = info.view_rect_to_user(region.rect(info)).map(f64::from);
            return rect[0] < rect[2]
                && rect[1] < rect[3]
                && self.apply_image_edit(target, ImageEdit::Move(rect), cx);
        }
        let images = doc.page_images(region.page);
        let Some((index, image)) = images
            .iter()
            .enumerate()
            .rev()
            .find(|(_, image)| image.contains(from))
        else {
            self.content.image = None;
            self.status = Some(tr("image-pick"));
            cx.notify();
            return false;
        };
        let target = ImageTarget {
            doc: doc.id,
            generation: doc.edit_generation(),
            page: region.page,
            index,
            rect: image.rect,
        };
        self.content.image = Some(target);
        let to = user(region.end);
        if from == to {
            self.status = Some(tr("image-selected"));
            cx.notify();
            true
        } else {
            let [x0, y0, x1, y1] = image.rect;
            let dx = to[0] - from[0];
            let dy = to[1] - from[1];
            self.apply_image_edit(
                target,
                ImageEdit::Move([x0 + dx, y0 + dy, x1 + dx, y1 + dy]),
                cx,
            )
        }
    }

    fn replace_page_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.content.image else {
            return;
        };
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("replace-page-image")),
        });
        cx.spawn_in(window, async move |workspace, cx| {
            let Ok(Ok(Some(paths))) = response.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let source = path.clone();
            let bytes = cx
                .background_executor()
                .spawn(async move { std::fs::read(source) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| match bytes {
                Ok(bytes) => {
                    let change = ImageEdit::Replace {
                        name: super::super::file_name(&path),
                        bytes: std::sync::Arc::new(bytes),
                    };
                    workspace.apply_image_edit(target, change, cx);
                }
                Err(error) => {
                    workspace.report_path_error(&path, error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_image_edit(
        &mut self,
        mut target: ImageTarget,
        change: ImageEdit,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active != Some(target.doc)
            || self
                .session
                .get(target.doc)
                .is_none_or(|doc| !target.valid(doc))
        {
            self.status = Some(tr("image-target-changed"));
            cx.notify();
            return false;
        }
        let deleted = matches!(change, ImageEdit::Delete);
        if let ImageEdit::Move(rect) = &change {
            target.rect = *rect;
        }
        let edit = Edit::EditPageImage {
            page: target.page,
            index: target.index,
            change,
        };
        if self.apply_edit(target.doc, edit, target.page, cx) {
            target.generation = self
                .session
                .get(target.doc)
                .expect("edited document")
                .edit_generation();
            self.content.image = (!deleted).then_some(target);
            true
        } else {
            false
        }
    }
}
