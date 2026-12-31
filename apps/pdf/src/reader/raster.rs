use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{Arc, mpsc},
};

use gpui_kit::{prelude::*, *};
use shell::metrics;

use crate::l10n::tr;
use pdfcraft_engine::{DocId, Document, Session};
use pdfcraft_render::{PageInfo, PageText, RenderRequest, RenderedPage, RequestKind, Tile};

use super::{accessibility::PageContent, rotation::Rotation, text_request};

// Four maximum-size whole-page rasters, including visible pages and lookahead.
const RASTER_BYTES: usize = 64 * 1024 * 1024;
const RASTER_COUNT: usize = 256;
const PREVIEW_LOOKAHEAD: usize = 5;
const PREVIEW_PRIORITY: usize = 2;
const PREVIEW_SIDE: f32 = 420.;
const TILE_SIDE: u32 = 512;
const WHOLE_PAGE_PIXELS: f32 = 4_000_000.;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    page: usize,
    kind: RequestKind,
    rotation: Rotation,
    scale: u32,
    tile: Option<Tile>,
    preview: bool,
}

impl From<RenderRequest> for Key {
    fn from(request: RenderRequest) -> Self {
        Self {
            page: request.page,
            kind: request.kind,
            rotation: Rotation::from_tag(request.tag),
            scale: request.scale.to_bits(),
            tile: request.tile,
            preview: request.preview,
        }
    }
}

struct Raster {
    image: Option<Arc<RenderImage>>,
    bytes: usize,
    used: u64,
}

impl Raster {
    fn decode(raster: RenderedPage) -> Self {
        let bytes = raster.rgba.len();
        let image = if raster.error.is_none() {
            let mut bgra = raster.rgba.to_vec();
            for pixel in bgra.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let rotation = Rotation::from_tag(raster.request.tag);
            image::RgbaImage::from_raw(raster.width, raster.height, bgra)
                .map(|rgba| Arc::new(RenderImage::new([image::Frame::new(rotation.raster(rgba))])))
        } else {
            None
        };
        Self {
            image,
            bytes,
            used: 0,
        }
    }
}

struct Conversion {
    keys: Vec<Key>,
    results: mpsc::Receiver<Vec<(Key, Raster)>>,
}

/// The active tab owns the engine queue. Converted images use a byte- and
/// count-bounded LRU, including old whole pages we can reuse during zoom.
#[derive(Default)]
pub(crate) struct PageCache {
    doc: Option<DocId>,
    generation: u64,
    images: HashMap<Key, Raster>,
    /// The pages as they were before the last edit, until they are drawn again.
    stale: HashMap<Key, Raster>,
    bytes: usize,
    texts: HashMap<usize, Option<Arc<PageText>>>,
    accessible: HashMap<usize, PageContent>,
    frame: u64,
    queued: Vec<RenderRequest>,
    conversion: Option<Conversion>,
}

pub(super) struct RasterPlan<'a> {
    pub visible: Range<usize>,
    pub sharp: &'a [RenderRequest],
    pub scale: f32,
    pub down: bool,
    pub rotation: Rotation,
    pub thumbnails: &'a [RenderRequest],
}

impl PageCache {
    pub(super) fn page_layers(
        &mut self,
        index: usize,
        info: &PageInfo,
        rasters: &[RenderRequest],
        density: f32,
        rotation: Rotation,
        cx: &App,
    ) -> Vec<AnyElement> {
        let mut layers = Vec::new();
        if let Some(backdrop) = rasters
            .first()
            .filter(|r| r.tile.is_none())
            .and_then(|&r| self.shown(r))
            .or_else(|| self.backdrop(index, rotation))
        {
            layers.push(img(backdrop).size_full().into_any_element());
        } else if rasters
            .first()
            .is_some_and(|&request| self.image(request).is_some_and(|image| image.is_none()))
        {
            layers.push(
                div()
                    .p(metrics::S24)
                    .text_size(metrics::text_small(cx))
                    .child(tr("render-error"))
                    .into_any_element(),
            );
        }
        for request in rasters
            .iter()
            .copied()
            .filter(|request| request.tile.is_some())
        {
            let Some(image) = self.shown(request) else {
                continue;
            };
            let tile = rotation.tile(
                request.tile.expect("tiled render"),
                pixel_dimensions(info, request.scale),
            );
            layers.push(
                img(image)
                    .absolute()
                    .left(px(tile.x as f32 / density))
                    .top(px(tile.y as f32 / density))
                    .w(px(tile.w as f32 / density))
                    .h(px(tile.h as f32 / density))
                    .into_any_element(),
            );
        }
        layers
    }

    pub(crate) fn compare_frames(
        &mut self,
        doc: &Document,
        pages: &[(usize, Bounds<Pixels>, f32)],
        viewport: Bounds<Pixels>,
        window: &mut Window,
        cx: &App,
    ) -> Vec<Vec<AnyElement>> {
        let rotation = Rotation::default();
        let density = window.scale_factor();
        let requests: Vec<_> = pages
            .iter()
            .map(|&(page, bounds, scale)| {
                sharp_requests(
                    page,
                    &doc.info.pages[page],
                    bounds,
                    viewport,
                    scale * density,
                    density,
                    rotation,
                )
            })
            .collect();
        let sharp: Vec<_> = requests.iter().flatten().copied().collect();
        let visible = pages
            .first()
            .zip(pages.last())
            .map_or(0..0, |(first, last)| first.0..last.0 + 1);
        // Individual pairs fit by width. Only the exact visible requests use
        // their pair's scale; nearby pages use the ordinary preview cache.
        self.update(
            doc,
            RasterPlan {
                visible,
                sharp: &sharp,
                scale: 1.,
                down: true,
                rotation,
                thumbnails: &[],
            },
            window,
            cx,
        );
        pages
            .iter()
            .zip(requests)
            .map(|(&(page, _, _), requests)| {
                self.page_layers(
                    page,
                    &doc.info.pages[page],
                    &requests,
                    density,
                    rotation,
                    cx,
                )
            })
            .collect()
    }

    pub(crate) fn update_thumbnails(
        &mut self,
        doc: &Document,
        thumbnails: &[RenderRequest],
        window: &mut Window,
        cx: &App,
    ) {
        self.update(
            doc,
            RasterPlan {
                visible: 0..0,
                sharp: &[],
                scale: 1.,
                down: true,
                rotation: Rotation::default(),
                thumbnails,
            },
            window,
            cx,
        );
    }

    pub(crate) fn select(&mut self, id: Option<DocId>, session: &Session, window: &mut Window) {
        if self.doc == id {
            return;
        }
        if let Some(doc) = self.doc.and_then(|id| session.get(id)) {
            doc.renderer.set_queue(Vec::new());
        }
        self.clear(window);
        self.doc = id;
    }

    fn clear(&mut self, window: &mut Window) {
        for (_, raster) in self.images.drain().chain(self.stale.drain()) {
            if let Some(image) = raster.image {
                let _ = window.drop_image(image);
            }
        }
        self.bytes = 0;
        self.texts.clear();
        self.accessible.clear();
        self.queued.clear();
        self.conversion = None;
    }

    fn select_generation(&mut self, generation: u64, window: &mut Window) {
        if self.generation != generation {
            // What is on screen stays there until it is drawn again, else every
            // edit would show an empty page for a moment.
            for (key, raster) in std::mem::take(&mut self.images) {
                if let Some(old) = self.stale.insert(key, raster) {
                    drop_raster(old, window);
                }
            }
            let stale = std::mem::take(&mut self.stale);
            self.clear(window);
            self.stale = stale;
            self.generation = generation;
        }
    }

    pub(crate) fn thumbnail(&self, page: usize, scale: f32) -> Option<Arc<RenderImage>> {
        self.shown(RenderRequest {
            page,
            scale,
            preview: true,
            ..Default::default()
        })
    }

    /// A page as it is, or as it was until that is drawn.
    fn shown(&self, request: RenderRequest) -> Option<Arc<RenderImage>> {
        self.image(request).unwrap_or_else(|| {
            let raster = self.stale.get(&request.into())?;
            raster.image.clone()
        })
    }

    pub(crate) fn text(&self, page: usize) -> Option<Arc<PageText>> {
        self.texts.get(&page)?.clone()
    }

    pub(crate) fn current_text(&self, doc: &Document, page: usize) -> Option<Arc<PageText>> {
        (self.doc == Some(doc.id) && self.generation == doc.edit_generation())
            .then(|| self.text(page))
            .flatten()
    }

    pub(super) fn accessible_text(&mut self, doc: &Document, page: usize) -> PageContent {
        if let Some(text) = self.current_text(doc, page) {
            self.accessible
                .entry(page)
                .or_insert_with(|| PageContent::from_text(&text))
                .clone()
        } else if self.doc == Some(doc.id)
            && self.generation == doc.edit_generation()
            && self.texts.contains_key(&page)
        {
            PageContent::Unavailable
        } else {
            PageContent::Loading
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_text(&mut self, page: usize, text: Arc<PageText>) {
        self.accessible.remove(&page);
        self.texts.insert(page, Some(text));
    }

    #[cfg(test)]
    pub(crate) fn forget_test_text(&mut self, page: usize) {
        self.accessible.remove(&page);
        self.texts.remove(&page);
    }

    pub(super) fn image(&self, request: RenderRequest) -> Option<Option<Arc<RenderImage>>> {
        self.images
            .get(&request.into())
            .map(|raster| raster.image.clone())
    }

    fn cached_page(&self, page: usize, rotation: Rotation) -> Option<Key> {
        best_page(&self.images, page, rotation)
    }

    pub(super) fn backdrop(&mut self, page: usize, rotation: Rotation) -> Option<Arc<RenderImage>> {
        let Some(key) = self.cached_page(page, rotation) else {
            return best_page(&self.stale, page, rotation)
                .and_then(|key| self.stale[&key].image.clone());
        };
        let raster = self.images.get_mut(&key)?;
        raster.used = self.frame;
        raster.image.clone()
    }

    pub(super) fn update(
        &mut self,
        doc: &Document,
        plan: RasterPlan<'_>,
        window: &mut Window,
        cx: &App,
    ) {
        let RasterPlan {
            visible,
            sharp,
            scale,
            down,
            rotation,
            thumbnails,
        } = plan;
        let generation = doc.edit_generation();
        self.select_generation(generation, window);
        self.frame += 1;
        let frame = self.frame;
        let pool = &doc.renderer;

        let mut requests = Vec::new();
        let pages = &doc.info.pages;
        // A sharp whole-page render already in flight is enough at ordinary
        // zoom. The preview has priority for a cold visible page.
        requests.extend(
            visible
                .clone()
                .filter(|&page| {
                    self.cached_page(page, rotation).is_none() || needs_tiles(&pages[page], scale)
                })
                .map(|page| preview(page, &pages[page])),
        );
        let ahead = visible.end..if visible.is_empty() {
            visible.end
        } else {
            (visible.end + PREVIEW_LOOKAHEAD).min(pages.len())
        };
        let behind = visible.start.saturating_sub(PREVIEW_LOOKAHEAD)..visible.start;
        let nearby: Vec<_> = if down {
            ahead.chain(behind.rev().take(1)).collect()
        } else {
            behind.rev().chain(ahead.take(1)).collect()
        };
        let split = nearby.len().min(PREVIEW_PRIORITY);
        let (next, rest) = nearby.split_at(split);
        requests.extend(next.iter().map(|&page| preview(page, &pages[page])));
        requests.extend_from_slice(sharp);
        let text_pages = if visible.is_empty() {
            visible.clone()
        } else {
            visible.start.saturating_sub(2)..(visible.end + 2).min(pages.len())
        };
        self.texts.retain(|page, _| text_pages.contains(page));
        if !self.accessible.is_empty() {
            self.accessible.retain(|page, _| text_pages.contains(page));
        }
        requests.extend(
            text_pages
                .filter(|page| !self.texts.contains_key(page))
                .map(text_request),
        );
        requests.extend(rest.iter().map(|&page| preview(page, &pages[page])));
        requests.extend(
            next.iter()
                .take(1)
                .filter(|&&page| !needs_tiles(&pages[page], scale))
                .map(|&page| whole_page(page, scale)),
        );
        // Keep the generation and display rotation with each result. The
        // engine rasterizes in its native page orientation.
        for request in &mut requests {
            request.tag = generation << 2;
            if request.kind == RequestKind::Pixels {
                request.tag |= rotation as u64;
            }
        }
        requests.extend(thumbnails.iter().map(|request| RenderRequest {
            tag: generation << 2,
            ..*request
        }));

        let wanted: HashSet<Key> = requests.iter().copied().map(Key::from).collect();
        let keep = |key: &Key| retain_raster(key, &visible, &wanted);
        self.retain(keep, window);
        self.stale.retain(|key, raster| {
            let stays = keep(key) && !self.images.contains_key(key);
            if !stays && let Some(image) = raster.image.take() {
                let _ = window.drop_image(image);
            }
            stays
        });
        if let Some(conversion) = &self.conversion {
            match conversion.results.try_recv() {
                Ok(results) => {
                    self.conversion = None;
                    for (key, mut raster) in results {
                        if keep(&key) {
                            raster.used = frame;
                            self.store(key, raster, window);
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.conversion = None,
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }

        if pool.is_inline() {
            for key in wanted {
                if key.kind != RequestKind::Text && !self.images.contains_key(&key) {
                    self.store(
                        key,
                        Raster {
                            image: None,
                            bytes: 0,
                            used: frame,
                        },
                        window,
                    );
                }
            }
            return;
        }
        if self.conversion.is_none() {
            let mut batch = Vec::new();
            while batch.len() < 4 {
                let Some(raster) = pool.try_recv() else { break };
                let key = raster.request.into();
                if raster.request.kind == RequestKind::Text {
                    if raster.request.tag >> 2 == generation && wanted.contains(&key) {
                        self.texts.insert(raster.request.page, raster.text);
                    }
                    continue;
                }
                if raster.request.tag >> 2 == generation
                    && wanted.contains(&key)
                    && !self.images.contains_key(&key)
                {
                    batch.push((key, raster));
                }
            }
            if !batch.is_empty() {
                let (send, results) = mpsc::sync_channel(1);
                let keys = batch.iter().map(|(key, _)| *key).collect();
                cx.background_executor()
                    .spawn(async move {
                        let _ = send.send(
                            batch
                                .into_iter()
                                .map(|(key, page)| (key, Raster::decode(page)))
                                .collect(),
                        );
                    })
                    .detach();
                self.conversion = Some(Conversion { keys, results });
            }
        }

        let mut seen = HashSet::new();
        requests.retain(|request| {
            let key = (*request).into();
            if request.kind == RequestKind::Text {
                return !self.texts.contains_key(&request.page) && seen.insert(key);
            }
            if let Some(raster) = self.images.get_mut(&key) {
                raster.used = frame;
                return false;
            }
            seen.insert(key)
                && self
                    .conversion
                    .as_ref()
                    .is_none_or(|batch| !batch.keys.contains(&key))
        });
        if self.queued != requests {
            pool.set_queue(requests.clone());
            self.queued = requests;
        }
        if !self.queued.is_empty() || self.conversion.is_some() {
            window.request_animation_frame();
        } else {
            for (_, raster) in self.stale.drain() {
                drop_raster(raster, window);
            }
        }
    }

    fn store(&mut self, key: Key, raster: Raster, window: &mut Window) {
        if raster.bytes > RASTER_BYTES {
            return;
        }
        self.evict(Some(key), window);
        while self.bytes + raster.bytes > RASTER_BYTES || self.images.len() >= RASTER_COUNT {
            if !self.evict(None, window) {
                return;
            }
        }
        self.bytes += raster.bytes;
        self.images.insert(key, raster);
    }

    fn retain(&mut self, keep: impl Fn(&Key) -> bool, window: &mut Window) {
        self.images.retain(|key, raster| {
            if keep(key) {
                return true;
            }
            self.bytes -= raster.bytes;
            if let Some(image) = &raster.image {
                let _ = window.drop_image(image.clone());
            }
            false
        });
    }

    fn evict(&mut self, key: Option<Key>, window: &mut Window) -> bool {
        let key = key.or_else(|| {
            self.images
                .iter()
                .min_by_key(|(key, raster)| (raster.used, key.tile.is_none()))
                .map(|(&key, _)| key)
        });
        if let Some(raster) = key.and_then(|key| self.images.remove(&key)) {
            self.bytes -= raster.bytes;
            if let Some(image) = raster.image {
                let _ = window.drop_image(image);
            }
            return true;
        }
        false
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn ready_for_capture(&self) -> bool {
        !self.images.is_empty() && self.queued.is_empty() && self.conversion.is_none()
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn raster_bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn has_backdrop(&self, page: usize, rotation: Rotation) -> bool {
        self.cached_page(page, rotation).is_some()
    }
}

fn drop_raster(raster: Raster, window: &mut Window) {
    if let Some(image) = raster.image {
        let _ = window.drop_image(image);
    }
}

fn best_page(images: &HashMap<Key, Raster>, page: usize, rotation: Rotation) -> Option<Key> {
    images
        .iter()
        .filter(|(key, raster)| {
            key.page == page
                && key.rotation == rotation
                && key.tile.is_none()
                && raster.image.is_some()
        })
        .max_by_key(|(key, raster)| (!key.preview, raster.used, key.scale))
        .map(|(&key, _)| key)
}

fn retain_raster(key: &Key, visible: &Range<usize>, wanted: &HashSet<Key>) -> bool {
    if wanted.contains(key) {
        return true;
    }
    if visible.is_empty() || key.tile.is_some() {
        return false;
    }
    if !key.preview {
        return visible.contains(&key.page);
    }
    // Keep small previews nearby for reverse scrolling, and keep old sharp
    // rasters only on screen where they can serve as zoom backdrops.
    (visible.start.saturating_sub(PREVIEW_LOOKAHEAD)..visible.end.saturating_add(PREVIEW_LOOKAHEAD))
        .contains(&key.page)
}

fn preview(page: usize, info: &PageInfo) -> RenderRequest {
    RenderRequest {
        page,
        scale: (PREVIEW_SIDE / info.width.max(info.height).max(1.)).min(1.),
        preview: true,
        ..Default::default()
    }
}

fn whole_page(page: usize, scale: f32) -> RenderRequest {
    RenderRequest {
        page,
        scale,
        ..Default::default()
    }
}

fn needs_tiles(page: &PageInfo, scale: f32) -> bool {
    let (width, height) = (page.width * scale, page.height * scale);
    width * height > WHOLE_PAGE_PIXELS || width.max(height) > 4096.
}

pub(super) fn pixel_dimensions(page: &PageInfo, scale: f32) -> [u32; 2] {
    [page.width, page.height].map(|length| (length * scale).round().max(1.) as u32)
}

pub(super) fn sharp_requests(
    index: usize,
    page: &PageInfo,
    bounds: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    scale: f32,
    density: f32,
    rotation: Rotation,
) -> Vec<RenderRequest> {
    let request = RenderRequest {
        tag: rotation as u64,
        ..whole_page(index, scale)
    };
    if !needs_tiles(page, scale) {
        return vec![request];
    }
    let intersection = bounds.intersect(&viewport);
    if intersection.size.width <= Pixels::ZERO || intersection.size.height <= Pixels::ZERO {
        return Vec::new();
    }
    let pixel = |p: Pixels| (f32::from(p) * density).max(0.);
    let [width, height] = rotation.dimensions(pixel_dimensions(page, scale));
    let start = intersection.origin - bounds.origin;
    let end = intersection.bottom_right() - bounds.origin;
    let left = pixel(start.x) as u32 / TILE_SIDE * TILE_SIDE;
    let top = pixel(start.y) as u32 / TILE_SIDE * TILE_SIDE;
    let right = (pixel(end.x).ceil() as u32).min(width);
    let bottom = (pixel(end.y).ceil() as u32).min(height);
    let mut requests = Vec::new();
    for y in (top..bottom).step_by(TILE_SIDE as usize) {
        for x in (left..right).step_by(TILE_SIDE as usize) {
            requests.push(RenderRequest {
                tile: Some(rotation.inverse().tile(
                    Tile {
                        x,
                        y,
                        w: (width - x).min(TILE_SIDE),
                        h: (height - y).min(TILE_SIDE),
                    },
                    [width, height],
                )),
                ..request
            });
        }
    }
    requests
}

#[cfg(test)]
mod tests {
    use super::{
        PageCache, RASTER_BYTES, Raster, Rotation, Tile, retain_raster, sharp_requests, whole_page,
    };
    use gpui_kit::{
        AppContext as _, Bounds, EmptyView, TestAppContext, WindowOptions, point, px, size,
    };
    use pdfcraft_render::{PageInfo, RenderRequest};

    #[gpui_kit::test]
    fn accessible_text_is_scoped_to_the_current_document_and_edit(cx: &mut TestAppContext) {
        use super::PageContent;
        use pdfcraft_engine::{
            Edit, NewAnnotation, Session, Shape, Style, ocr::PlacedWord, rect_quad,
        };
        use pdfcraft_render::PageRenderer;

        let opened = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), move |window, cx| {
                let mut session = Session::new();
                let bytes = session.create_blank(360., 480., 1).unwrap();
                let id = session.open("Scan.pdf", None, bytes.clone(), None).unwrap();
                let blank = session.open("Other.pdf", None, bytes, None).unwrap();
                let mut cache = PageCache::default();
                cache.select(Some(id), &session, window);
                let load = |session: &Session,
                            cache: &mut PageCache,
                            window: &mut gpui_kit::Window| {
                    let doc = session.get(id).unwrap();
                    cache.select_generation(doc.edit_generation(), window);
                    // Deliver the extraction from the real working PDF without
                    // scheduling the frame's raster work outside prepaint.
                    let text =
                        PageRenderer::new(doc.display.clone(), session.render_config(id).unwrap())
                            .render(super::text_request(0))
                            .text
                            .unwrap();
                    cache.set_test_text(0, text);
                    cache.accessible_text(doc, 0)
                };
                assert!(matches!(
                    load(&session, &mut cache, window),
                    PageContent::Empty
                ));
                session
                    .apply(
                        id,
                        Edit::AddOcrText {
                            page: 0,
                            words: vec![PlacedWord {
                                text: "Recognized words".into(),
                                origin: [36., 400.],
                                across: [110., 0.],
                                up: [0., 18.],
                                confidence: None,
                                source: String::new(),
                            }],
                        },
                    )
                    .unwrap();
                assert!(matches!(
                    cache.accessible_text(session.get(id).unwrap(), 0),
                    PageContent::Loading
                ));
                assert_eq!(
                    load(&session, &mut cache, window).transcript().as_deref(),
                    Some("Recognized words")
                );
                let shape = Shape::Redact {
                    quads: vec![rect_quad([10., 380., 200., 440.])],
                    overlay: String::new(),
                    look: Default::default(),
                };
                let style = Style::default_for(&shape);
                session
                    .apply(
                        id,
                        Edit::AddAnnotation(NewAnnotation {
                            page: 0,
                            shape,
                            style,
                            contents: String::new(),
                            author: "Test".into(),
                        }),
                    )
                    .unwrap();
                session
                    .apply(id, Edit::ApplyRedactions { pages: None })
                    .unwrap();
                assert!(matches!(
                    cache.accessible_text(session.get(id).unwrap(), 0),
                    PageContent::Loading
                ));
                assert!(matches!(
                    load(&session, &mut cache, window),
                    PageContent::Empty
                ));
                session.undo(id).unwrap();
                assert!(matches!(
                    cache.accessible_text(session.get(id).unwrap(), 0),
                    PageContent::Loading
                ));
                assert_eq!(
                    load(&session, &mut cache, window).transcript().as_deref(),
                    Some("Recognized words")
                );
                cache.select(Some(blank), &session, window);
                assert!(cache.accessible.is_empty());
                assert!(matches!(
                    cache.accessible_text(session.get(blank).unwrap(), 0),
                    PageContent::Loading
                ));
                cx.new(|_| EmptyView)
            })
        });
        cx.foreground_executor().block_test(opened).unwrap();
    }

    #[gpui_kit::test]
    fn raster_cache_retires_far_pages_even_below_its_budget(cx: &mut TestAppContext) {
        let opened = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), move |window, cx| {
                let mut cache = PageCache::default();
                let thumbnail = RenderRequest {
                    preview: true,
                    ..whole_page(99, 1.)
                };
                let out_of_view_tile = RenderRequest {
                    tile: Some(Tile {
                        x: 0,
                        y: 0,
                        w: 1,
                        h: 1,
                    }),
                    ..whole_page(10, 1.)
                };
                let nearby = RenderRequest {
                    preview: true,
                    ..whole_page(8, 1.)
                };
                let far = RenderRequest {
                    preview: true,
                    ..whole_page(16, 1.)
                };
                let whole_pages = [0, 7, 8, 10, 12, 13].map(|page| whole_page(page, 1.));
                for request in
                    whole_pages
                        .into_iter()
                        .chain([thumbnail, out_of_view_tile, nearby, far])
                {
                    cache.store(
                        request.into(),
                        Raster {
                            image: None,
                            bytes: 40,
                            used: 0,
                        },
                        window,
                    );
                }
                let wanted = [thumbnail.into()].into_iter().collect();
                cache.retain(|key| retain_raster(key, &(10..11), &wanted), window);
                for page in [0, 7, 8, 12, 13] {
                    assert!(cache.image(whole_page(page, 1.)).is_none());
                }
                assert!(cache.image(whole_page(10, 1.)).is_some());
                assert!(cache.image(thumbnail).is_some());
                assert!(cache.image(nearby).is_some());
                assert!(cache.image(far).is_none());
                assert!(cache.image(out_of_view_tile).is_none());
                assert_eq!(cache.bytes, 120);
                cx.new(|_| EmptyView)
            })
        });
        cx.foreground_executor().block_test(opened).unwrap();
    }

    #[gpui_kit::test]
    fn raster_cache_evicts_the_oldest_image_before_exceeding_the_byte_budget(
        cx: &mut TestAppContext,
    ) {
        let opened = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), move |window, cx| {
                let mut cache = PageCache::default();
                for page in 0..4 {
                    let key = whole_page(page, 1.).into();
                    cache.store(
                        key,
                        Raster {
                            image: None,
                            bytes: RASTER_BYTES / 3,
                            used: page as u64,
                        },
                        window,
                    );
                }
                assert_eq!(cache.images.len(), 3);
                assert_eq!(cache.bytes, RASTER_BYTES / 3 * 3);
                assert!(!cache.images.contains_key(&whole_page(0, 1.).into()));
                cache.clear(window);
                assert_eq!(cache.bytes, 0);
                cx.new(|_| EmptyView)
            })
        });
        cx.foreground_executor().block_test(opened).unwrap();
    }

    #[gpui_kit::test]
    fn a_page_stays_in_sight_until_an_edit_of_it_is_drawn(cx: &mut TestAppContext) {
        let opened = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), move |window, cx| {
                let raster = |side: u32| Raster {
                    image: Some(std::sync::Arc::new(gpui_kit::RenderImage::new([
                        image::Frame::new(image::RgbaImage::new(side, side)),
                    ]))),
                    bytes: 4,
                    used: 0,
                };
                let page = whole_page(0, 1.);
                let width =
                    |cache: &PageCache| cache.shown(page).map(|image| image.size(0).width.0);
                let mut cache = PageCache::default();
                cache.store(page.into(), raster(1), window);
                cache.select_generation(1, window);
                // A second edit before the first is drawn.
                cache.select_generation(2, window);
                assert!(cache.image(page).is_none());
                assert_eq!(width(&cache), Some(1));
                assert!(cache.backdrop(0, Rotation::Upright).is_some());
                cache.store(page.into(), raster(2), window);
                assert_eq!(width(&cache), Some(2));
                cache.clear(window);
                assert_eq!(width(&cache), None);
                cx.new(|_| EmptyView)
            })
        });
        cx.foreground_executor().block_test(opened).unwrap();
    }

    #[test]
    fn high_zoom_only_requests_tiles_intersecting_the_viewport() {
        let page = PageInfo {
            width: 600.,
            height: 800.,
            label: "1".into(),
            crop: [0., 0., 600., 800.],
            rotation: 0,
        };
        let page_bounds = Bounds::new(point(px(10.), px(50.)), size(px(1200.), px(1600.)));
        let viewport = Bounds::new(point(px(360.), px(350.)), size(px(40.), px(50.)));
        let requests = sharp_requests(0, &page, page_bounds, viewport, 4., 2., Rotation::Upright);
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].tile,
            Some(Tile {
                x: 512,
                y: 512,
                w: 512,
                h: 512
            })
        );
    }
}
