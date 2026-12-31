use std::sync::Arc;

use fluent_bundle::FluentArgs;
use gpui_kit::{base::Disableable as _, prelude::*, *};
use pdfcraft_engine::DocId;
use pdfcraft_render::{PageInfo, PageRenderer, RenderConfig, RenderRequest};
use shell::{
    metrics,
    widgets::{ButtonLabel as _, button},
    workspace::window_palette,
};
use zeroize::Zeroizing;

use super::{Workspace, tr, tr_args};

struct Revision {
    bytes: Arc<Vec<u8>>,
    password: Option<Zeroizing<String>>,
    pages: Vec<PageInfo>,
    page: usize,
    image: Option<(Arc<RenderImage>, f32, f32)>,
    failed: bool,
    focus: FocusHandle,
}

impl Workspace {
    pub(super) fn open_signed_revision(
        &mut self,
        id: DocId,
        generation: u64,
        revision: usize,
        len: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self
            .session
            .get(id)
            .filter(|doc| doc.edit_generation() == generation)
        else {
            return;
        };
        let Some(bytes) = doc.bytes.get(..len) else {
            return;
        };
        let bytes = Arc::new(bytes.to_vec());
        let password = doc.password.clone().map(Zeroizing::new);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |workspace, cx| {
            let prepared = executor
                .spawn(async move {
                    let info = pdfcraft_render::inspect(
                        bytes.clone(),
                        password.as_deref().map(String::as_str),
                    )?;
                    Ok::<_, pdfcraft_render::OpenError>((info.pages, bytes, password))
                })
                .await;
            let opening = prepared.ok().map(|(pages, bytes, password)| {
                cx.update(|cx| {
                    let mut args = FluentArgs::new();
                    args.set("revision", revision);
                    let bounds = Bounds::centered(None, size(px(800.), px(860.)), cx);
                    gpui_kit::open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            titlebar: Some(TitlebarOptions {
                                title: Some(tr_args("pdf-signed-revision-title", &args)),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                        cx,
                        move |window, cx| {
                            cx.new(|cx| {
                                let focus = cx.focus_handle();
                                window.focus(&focus, cx);
                                let mut preview = Revision {
                                    bytes,
                                    password,
                                    pages,
                                    page: 0,
                                    image: None,
                                    failed: false,
                                    focus,
                                };
                                preview.show_page(0, cx);
                                preview
                            })
                        },
                    )
                })
            });
            let opened = match opening {
                Some(opening) => opening.await.is_ok(),
                None => false,
            };
            if !opened {
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.status = Some(tr("pdf-signed-revision-error"));
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Revision {
    fn show_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let Some(info) = self.pages.get(page) else {
            return;
        };
        self.page = page;
        self.image = None;
        self.failed = false;
        let scale = (720. / info.width.max(1.))
            .min(1600. / info.height.max(1.))
            .min(2.);
        let bytes = self.bytes.clone();
        let password = self.password.clone();
        let image = cx.background_executor().spawn(async move {
            let mut renderer = PageRenderer::new(
                bytes,
                RenderConfig {
                    password: password.as_deref().map(|value| Arc::from(value.as_str())),
                    ..Default::default()
                },
            );
            let raster = renderer.render(RenderRequest {
                page,
                scale,
                ..Default::default()
            });
            if raster.error.is_some() {
                return None;
            }
            let mut bgra = raster.rgba.to_vec();
            for pixel in bgra.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let frame = image::RgbaImage::from_raw(raster.width, raster.height, bgra)?;
            Some((
                Arc::new(RenderImage::new([image::Frame::new(frame)])),
                raster.width as f32,
                raster.height as f32,
            ))
        });
        cx.spawn(async move |view, cx| {
            let image = image.await;
            let _ = view.update(cx, |view, cx| {
                if view.page == page {
                    view.failed = image.is_none();
                    view.image = image;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Revision {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = window_palette(window, cx);
        let page = self.page;
        let count = self.pages.len();
        let mut args = FluentArgs::new();
        args.set("page", page + 1);
        args.set("count", count);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(p.panel)
            .text_color(p.ink)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics::S8)
                    .p(metrics::S8)
                    .child(
                        button("pdf-revision-prev", p, cx)
                            .label_text(tr("pdf-signed-revision-prev"), cx)
                            .disabled(page == 0)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.show_page(page.saturating_sub(1), cx)
                            })),
                    )
                    .child(tr_args("pdf-signed-revision-page", &args))
                    .child(
                        button("pdf-revision-next", p, cx)
                            .label_text(tr("pdf-signed-revision-next"), cx)
                            .disabled(page + 1 >= count)
                            .on_click(
                                cx.listener(move |view, _, _, cx| view.show_page(page + 1, cx)),
                            ),
                    )
                    .child(
                        button("pdf-revision-close", p, cx)
                            .label_text(tr("pdf-signed-revision-close"), cx)
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
            .child(
                div()
                    .id("signed-revision-page")
                    .flex_1()
                    .overflow_scroll()
                    .p(metrics::S8)
                    .child(match &self.image {
                        Some((image, width, height)) => img(image.clone())
                            .w(px(*width))
                            .h(px(*height))
                            .into_any_element(),
                        None if count == 0 => div().child(tr("no-pages")).into_any_element(),
                        None if self.failed => div()
                            .child(tr("pdf-signed-revision-error"))
                            .into_any_element(),
                        None => div()
                            .child(tr("pdf-signed-revision-loading"))
                            .into_any_element(),
                    }),
            )
    }
}
