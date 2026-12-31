use std::{cell::Cell, ops::Range, rc::Rc};

use gpui_kit::{base::ElementExt as _, prelude::*, *};
use pdfcraft_engine::Document;
use pdfcraft_render::{PageInfo, RenderRequest};
use shell::{PageScrollbar, metrics, palette::Palette};

use crate::{
    l10n::tr,
    workspace::{AnnotationOutline, Find, Workspace},
};

mod accessibility;
mod input;
mod raster;
mod rotation;
mod text;
use crate::tool::Tool;
use gpui_kit::component::input::{Textarea, TextareaState};
use input::{Interaction, PageInput, comment_tip, mark_rect};
pub(crate) use text::{TextPoint, TextSelection, text_request};

pub(crate) use raster::PageCache;
use raster::{RasterPlan, sharp_requests};
use rotation::Rotation;

// At 100%, a PDF point is a 96-dpi logical pixel scaled from 72 dpi.
const ACTUAL_SIZE: f32 = 96. / 72.;
const ZOOM_STEP: f32 = 1.2;
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 4.;
const INSET: Pixels = metrics::S24;
const GAP: Pixels = metrics::S16;

#[derive(Clone, Copy)]
pub(crate) enum Zoom {
    In,
    Out,
    Actual,
    FitWidth,
    FitPage,
    At(f32, Point<Pixels>),
    PdfScale(f32),
}

#[derive(Clone, Copy)]
pub(crate) enum Navigation {
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PageMode {
    #[default]
    Continuous,
    Single,
    TwoPages,
}

struct Placement {
    top: Pixels,
    size: Size<Pixels>,
}

struct Layout {
    pages: Vec<Placement>,
    scale: f32,
    size: Size<Pixels>,
    max_width: f32,
    max_height: f32,
    spread_width: f32,
}

impl Layout {
    fn new(pages: &[PageInfo], scale: f32, rotation: Rotation) -> Self {
        let dimensions = |page: &PageInfo| rotation.dimensions([page.width, page.height]);
        let max_width = pages
            .iter()
            .map(|page| dimensions(page)[0])
            .fold(1., f32::max);
        let max_height = pages
            .iter()
            .map(|page| dimensions(page)[1])
            .fold(1., f32::max);
        let spread_width = pages
            .chunks(2)
            .map(|pair| pair.iter().map(|page| dimensions(page)[0]).sum::<f32>())
            .fold(1., f32::max);
        let mut top = INSET;
        let pages: Vec<_> = pages
            .iter()
            .map(|page| {
                let [width, height] = dimensions(page);
                let size = size(px(width * scale), px(height * scale));
                let placement = Placement { top, size };
                top += size.height + GAP;
                placement
            })
            .collect();
        Self {
            scale,
            size: size(px(max_width * scale) + INSET * 2., top - GAP + INSET),
            pages,
            max_width,
            max_height,
            spread_width,
        }
    }

    fn extent(&self, viewport: Size<Pixels>) -> Size<Pixels> {
        size(self.size.width.max(viewport.width), self.size.height)
    }

    fn visible(&self, y: Pixels, height: Pixels) -> Range<usize> {
        let start = self
            .pages
            .partition_point(|page| page.top + page.size.height <= y);
        let end = self.pages.partition_point(|page| page.top < y + height);
        start..end.max(start)
    }

    fn current(&self, y: Pixels, height: Pixels) -> Option<usize> {
        let last = self.pages.len().checked_sub(1)?;
        if y > Pixels::ZERO && y + height >= self.size.height {
            return Some(last);
        }
        Some(self.visible(y, height).start.min(last))
    }

    fn page_bounds(&self, index: usize, viewport: Size<Pixels>) -> Bounds<Pixels> {
        let page = &self.pages[index];
        let left = (self.extent(viewport).width - page.size.width) / 2.;
        Bounds::new(point(left, page.top), page.size)
    }

    fn clamp(&self, offset: Point<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
        let extent = self.extent(viewport);
        point(
            offset.x.clamp(
                Pixels::ZERO,
                (extent.width - viewport.width).max(Pixels::ZERO),
            ),
            offset.y.clamp(
                Pixels::ZERO,
                (extent.height - viewport.height).max(Pixels::ZERO),
            ),
        )
    }

    fn keep_anchor(
        &self,
        old: &Self,
        scroll: Point<Pixels>,
        viewport: Size<Pixels>,
        pointer: Option<Point<Pixels>>,
    ) -> Point<Pixels> {
        let Some(last) = old.pages.len().checked_sub(1) else {
            return scroll;
        };
        let top = old.visible(scroll.y, viewport.height).start.min(last);
        let anchor = pointer.and_then(|pointer| {
            let at = pointer + scroll;
            let index = old.visible(at.y, Pixels::ZERO).start;
            (index < old.pages.len() && old.page_bounds(index, viewport).contains(&at))
                .then_some((index, pointer))
        });
        let (index, cursor) = anchor.unwrap_or((top, point(viewport.width / 2., Pixels::ZERO)));
        let old_page = old.page_bounds(index, viewport);
        let new_page = self.page_bounds(index, viewport);
        let scale = self.scale / old.scale;
        self.clamp(
            new_page.origin + (scroll + cursor - old_page.origin) * scale - cursor,
            viewport,
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PageSelection {
    pub page: usize,
    /// Fractions of the displayed page. Zoom and screen density leave these unchanged.
    pub start: [f32; 2],
    pub end: [f32; 2],
}

impl PageSelection {
    pub(crate) fn rect(self, page: &PageInfo) -> [f32; 4] {
        let [left, top, right, bottom] = self.fractions();
        [
            left * page.width,
            top * page.height,
            right * page.width,
            bottom * page.height,
        ]
    }

    fn fractions(self) -> [f32; 4] {
        [
            self.start[0].min(self.end[0]),
            self.start[1].min(self.end[1]),
            self.start[0].max(self.end[0]),
            self.start[1].max(self.end[1]),
        ]
    }
}

fn fraction_at(position: Point<Pixels>, bounds: Bounds<Pixels>) -> [f32; 2] {
    let fraction = |position: Pixels, length: Pixels| {
        (f32::from(position) / f32::from(length).max(f32::EPSILON)).clamp(0., 1.)
    };
    let local = position - bounds.origin;
    [
        fraction(local.x, bounds.size.width),
        fraction(local.y, bounds.size.height),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Fit {
    Width,
    Page,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ReadZoom {
    scale: u32,
    fit: Option<Fit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ReadPosition {
    pub page: usize,
    /// Window origin relative to the page, in ten-thousandths of its dimensions.
    offset: [i32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedView {
    position: ReadPosition,
    mode: PageMode,
    zoom: ReadZoom,
    rotation: Rotation,
}

pub(crate) struct Overlays<'a> {
    pub palette: Palette,
    pub find: Option<&'a Find>,
    pub reader_focused: bool,
    pub area_tool: bool,
    pub tool: Tool,
    pub inline_text: Option<InlineText<'a>>,
    pub image: Option<PageOutline>,
    pub comment: Option<AnnotationOutline>,
    pub note: Option<NoteEditor>,
    pub selection_panel: Option<Entity<shell::local_ai::Panel>>,
}

pub(crate) struct NoteEditor {
    pub page: usize,
    pub anchor: [f32; 4],
    pub pending: bool,
    pub content: AnyElement,
}

pub(crate) struct PageOutline {
    pub page: usize,
    pub view: [f32; 4],
}

pub(crate) struct InlineText<'a> {
    pub page: usize,
    pub view: [f32; 4],
    pub input: &'a Entity<TextareaState>,
}

pub(crate) struct Reader {
    layout: Layout,
    mode: PageMode,
    rotation: Rotation,
    fit: Option<Fit>,
    selected: Rc<Cell<Option<usize>>>,
    pending_position: Cell<Option<ReadPosition>>,
    selection: Rc<Cell<Option<PageSelection>>>,
    scrollbar: PageScrollbar<ScrollHandle>,
    input: Rc<Interaction>,
    previous_y: Pixels,
    down: bool,
}

impl Reader {
    pub(crate) fn new(pages: &[PageInfo]) -> Self {
        Self {
            layout: Layout::new(pages, ACTUAL_SIZE, Rotation::Upright),
            mode: PageMode::Continuous,
            rotation: Rotation::Upright,
            fit: None,
            selected: Rc::default(),
            pending_position: Cell::default(),
            selection: Rc::default(),
            scrollbar: PageScrollbar::new(ScrollHandle::new()),
            input: Rc::default(),
            previous_y: Pixels::ZERO,
            down: true,
        }
    }

    pub(crate) fn mode(&self) -> PageMode {
        self.mode
    }

    pub(crate) fn set_mode(&mut self, mode: PageMode) {
        if self.mode != mode {
            let page = self.current().unwrap_or(0);
            self.mode = mode;
            self.go_to(page);
        }
    }

    pub(crate) fn rotate_view(&mut self, pages: &[PageInfo]) {
        let page = self.current().unwrap_or(0);
        self.rotation = self.rotation.clockwise();
        self.layout = Layout::new(pages, self.layout.scale, self.rotation);
        self.go_to(page);
    }

    fn spread_size(&self) -> usize {
        if self.mode == PageMode::TwoPages {
            2
        } else {
            1
        }
    }

    fn spread(&self) -> Range<usize> {
        let span = self.spread_size();
        let start = self.selected.get().unwrap_or(0) / span * span;
        start..(start + span).min(self.layout.pages.len())
    }

    fn spread_extent(&self, pages: Range<usize>) -> Size<Pixels> {
        self.layout.pages[pages]
            .iter()
            .fold(size(INSET * 2. - GAP, INSET * 2.), |extent, page| {
                size(
                    extent.width + page.size.width + GAP,
                    extent.height.max(page.size.height + INSET * 2.),
                )
            })
    }

    fn fit_scale(&self, fit: Fit, viewport: Size<Pixels>) -> f32 {
        let (width, available) = if self.mode == PageMode::TwoPages {
            (self.layout.spread_width, viewport.width - INSET * 2. - GAP)
        } else {
            (self.layout.max_width, viewport.width - INSET * 2.)
        };
        let proportion = |available: Pixels, actual: f32| f32::from(available.max(px(1.))) / actual;
        let scale = match fit {
            Fit::Width => proportion(available, width),
            Fit::Page => proportion(available, width).min(proportion(
                viewport.height - INSET * 2.,
                self.layout.max_height,
            )),
        };
        scale.clamp(ACTUAL_SIZE * MIN_ZOOM, ACTUAL_SIZE * MAX_ZOOM)
    }

    pub(crate) fn zoom(&mut self, zoom: Zoom, pages: &[PageInfo]) {
        self.fit = match zoom {
            Zoom::FitWidth => Some(Fit::Width),
            Zoom::FitPage => Some(Fit::Page),
            _ => None,
        };
        let viewport = self.scrollbar.handle().bounds();
        let pointer = match zoom {
            Zoom::At(_, pointer) if viewport.contains(&pointer) => Some(pointer - viewport.origin),
            Zoom::In | Zoom::Out | Zoom::Actual => {
                Some(point(viewport.size.width / 2., viewport.size.height / 2.))
            }
            _ => None,
        };
        let scale = match zoom {
            Zoom::In => self.layout.scale * ZOOM_STEP,
            Zoom::Out => self.layout.scale / ZOOM_STEP,
            Zoom::At(factor, _) => self.layout.scale * factor,
            Zoom::Actual => ACTUAL_SIZE,
            Zoom::PdfScale(scale) => scale * ACTUAL_SIZE,
            Zoom::FitPage | Zoom::FitWidth => self.fit_scale(self.fit.unwrap(), viewport.size),
        }
        .clamp(ACTUAL_SIZE * MIN_ZOOM, ACTUAL_SIZE * MAX_ZOOM);
        if scale.is_finite() {
            self.set_scale(scale, pages, viewport.size, pointer);
        }
    }

    fn set_scale(
        &mut self,
        scale: f32,
        pages: &[PageInfo],
        viewport: Size<Pixels>,
        pointer: Option<Point<Pixels>>,
    ) {
        if self.layout.scale == scale {
            return;
        }
        let layout = Layout::new(pages, scale, self.rotation);
        let scroll = self.scrollbar.handle();
        if self.mode != PageMode::Continuous {
            let at = Point::default() - scroll.offset();
            let cursor = pointer.unwrap_or(point(viewport.width / 2., Pixels::ZERO));
            let page = self
                .spread()
                .find(|&index| self.page_bounds(index, viewport).contains(&(at + cursor)))
                .or_else(|| self.current());
            if let Some(page) = page {
                let old = self.page_bounds(page, viewport);
                let scale_factor = scale / self.layout.scale;
                self.layout = layout;
                let new = self.page_bounds(page, viewport);
                self.set_scroll(new.origin + (at + cursor - old.origin) * scale_factor - cursor);
            } else {
                self.layout = layout;
            }
            return;
        }
        let offset = layout.keep_anchor(
            &self.layout,
            Point::default() - scroll.offset(),
            viewport,
            pointer,
        );
        scroll.set_offset(Point::default() - offset);
        self.layout = layout;
    }

    pub(crate) fn select_region(&self, selection: PageSelection) {
        self.selection.set(Some(selection));
    }

    pub(crate) fn selection(&self) -> Option<PageSelection> {
        self.selection.get()
    }

    pub(crate) fn view_direction(&self, direction: [f64; 2]) -> [f64; 2] {
        self.rotation.inverse().direction(direction)
    }

    pub(crate) fn clear_selection(&self) {
        self.selection.set(None);
        self.input.cancel_gesture();
    }

    pub(crate) fn reflow(&mut self, pages: &[PageInfo], page: usize) {
        self.clear_selection();
        let same_sizes = self.layout.pages.len() == pages.len()
            && self.layout.pages.iter().zip(pages).all(|(old, new)| {
                let [width, height] = self.rotation.dimensions([new.width, new.height]);
                old.size
                    == size(
                        px(width * self.layout.scale),
                        px(height * self.layout.scale),
                    )
            });
        if same_sizes && self.current() == Some(page) {
            return;
        }
        self.layout = Layout::new(pages, self.layout.scale, self.rotation);
        self.go_to(page);
    }

    pub(crate) fn go_to(&self, page: usize) {
        self.pending_position.set(None);
        self.selection.set(None);
        let scroll = self.scrollbar.handle();
        let viewport = scroll.bounds().size;
        let page = page.min(self.layout.pages.len().saturating_sub(1));
        self.selected.set(Some(page));
        if self.mode != PageMode::Continuous {
            scroll.set_offset(Point::default());
            return;
        }
        let top = self
            .layout
            .pages
            .get(page)
            .map_or(Pixels::ZERO, |page| page.top - INSET);
        let offset = self.layout.clamp(point(-scroll.offset().x, top), viewport);
        scroll.set_offset(Point::default() - offset);
    }

    pub(crate) fn text_selection(&self) -> Option<TextSelection> {
        self.input.selection.get()
    }

    pub(crate) fn select_all_text(&self) {
        self.input
            .selection
            .set(TextSelection::all(self.layout.pages.len()));
    }

    pub(crate) fn select_text(&self, selection: TextSelection) {
        self.input.selection.set(Some(selection));
    }

    pub(crate) fn position(&self) -> Option<ReadPosition> {
        if let Some(position) = self.pending_position.get() {
            return Some(position);
        }
        let page = self.current()?;
        let scroll = self.scrollbar.handle();
        let bounds = self.page_bounds(page, scroll.bounds().size);
        let offset = Point::default() - scroll.offset() - bounds.origin;
        let fraction =
            |offset: Pixels, length: Pixels| f32::from(offset) / f32::from(length).max(1.);
        let [x, y] = self.rotation.inverse().point(
            [
                fraction(offset.x, bounds.size.width),
                fraction(offset.y, bounds.size.height),
            ],
            [1., 1.],
        );
        Some(ReadPosition {
            page,
            offset: [(x * 10_000.).round() as i32, (y * 10_000.).round() as i32],
        })
    }

    pub(crate) fn restore_position(&self, position: ReadPosition) {
        let page = position.page.min(self.layout.pages.len().saturating_sub(1));
        if self.layout.pages.is_empty() {
            return;
        }
        self.go_to(page);
        let bounds = self.page_bounds(page, self.scrollbar.handle().bounds().size);
        let [x, y] = self
            .rotation
            .point(position.offset.map(|part| part as f32 / 10_000.), [1., 1.]);
        self.set_scroll(bounds.origin + point(bounds.size.width * x, bounds.size.height * y));
    }

    pub(crate) fn saved_view(&self) -> Option<SavedView> {
        Some(SavedView {
            position: self.position()?,
            mode: self.mode,
            zoom: self.read_zoom(),
            rotation: self.rotation,
        })
    }

    pub(crate) fn restore_view(&mut self, view: SavedView, pages: &[PageInfo]) {
        self.mode = view.mode;
        self.rotation = view.rotation;
        self.layout = Layout::new(pages, self.layout.scale, self.rotation);
        self.restore_visit(view.position, view.zoom, pages);
        if !pages.is_empty() {
            // Inactive restored tabs have no viewport yet. Preserve their
            // saved anchor until real layout can clamp the scroll offset.
            self.pending_position.set(Some(ReadPosition {
                page: view.position.page.min(pages.len() - 1),
                ..view.position
            }));
        }
    }

    pub(crate) fn read_zoom(&self) -> ReadZoom {
        ReadZoom {
            scale: self.layout.scale.to_bits(),
            fit: self.fit,
        }
    }

    pub(crate) fn restore_visit(
        &mut self,
        position: ReadPosition,
        zoom: ReadZoom,
        pages: &[PageInfo],
    ) {
        self.clear_selection();
        self.fit = zoom.fit;
        self.set_scale(
            f32::from_bits(zoom.scale),
            pages,
            self.scrollbar.handle().bounds().size,
            None,
        );
        self.restore_position(position);
    }

    pub(crate) fn go_to_fraction(&self, page: usize, at: [Option<f32>; 2]) {
        let [x, y] = self.rotation.fractions(at);
        self.go_to(page);
        if x.is_none() && y.is_none() {
            return;
        }
        let scroll = self.scrollbar.handle();
        let bounds = self.page_bounds(page, scroll.bounds().size);
        let old = Point::default() - scroll.offset();
        self.set_scroll(point(
            x.map_or(old.x, |x| bounds.left() + bounds.size.width * x),
            y.map_or(old.y, |y| bounds.top() + bounds.size.height * y),
        ));
    }

    pub(crate) fn reveal(&self, page: usize, [x, y]: [f32; 2]) {
        self.go_to(page);
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let viewport = self.scrollbar.handle().bounds().size;
        let bounds = self.page_bounds(page, viewport);
        let back = self.rotation.dimensions([
            f32::from(bounds.size.width) / self.layout.scale,
            f32::from(bounds.size.height) / self.layout.scale,
        ]);
        let [x, y] = self.rotation.point([x, y], back);
        self.set_scroll(
            bounds.origin + point(px(x * self.layout.scale), px(y * self.layout.scale))
                - point(viewport.width / 2., viewport.height / 2.),
        );
    }

    pub(crate) fn navigate(&self, navigation: Navigation) {
        let scroll = self.scrollbar.handle();
        let offset = Point::default() - scroll.offset();
        let viewport = scroll.bounds().size;
        let step = px(42.);
        if self.mode != PageMode::Continuous {
            let spread = self.spread();
            let extent = self.extent(viewport);
            let at = match navigation {
                Navigation::PageUp => Some(offset - point(Pixels::ZERO, viewport.height)),
                Navigation::PageDown => Some(offset + point(Pixels::ZERO, viewport.height)),
                Navigation::Up => Some(offset - point(Pixels::ZERO, step)),
                Navigation::Down => Some(offset + point(Pixels::ZERO, step)),
                Navigation::Left if extent.width > viewport.width => {
                    self.set_scroll(offset - point(step, Pixels::ZERO));
                    return;
                }
                Navigation::Right if extent.width > viewport.width => {
                    self.set_scroll(offset + point(step, Pixels::ZERO));
                    return;
                }
                _ => None,
            };
            if let Some(at) = at {
                self.set_scroll(at);
                if offset != Point::default() - scroll.offset() {
                    return;
                }
            }
            let page = match navigation {
                Navigation::PageUp | Navigation::Left | Navigation::Up => {
                    spread.start.saturating_sub(self.spread_size())
                }
                Navigation::PageDown | Navigation::Right | Navigation::Down => self
                    .layout
                    .pages
                    .get(spread.end)
                    .map_or(spread.start, |_| spread.end),
                Navigation::Home => 0,
                Navigation::End => self.layout.pages.len().saturating_sub(1),
            };
            if spread.contains(&page) && !matches!(navigation, Navigation::Home | Navigation::End) {
                return;
            }
            self.go_to(page);
            if matches!(
                navigation,
                Navigation::PageUp | Navigation::Up | Navigation::End
            ) {
                self.set_scroll(point(offset.x, self.extent(viewport).height));
            }
            return;
        }
        let mut offset = scroll.offset();
        let height = scroll.bounds().size.height;
        self.selected.set(None);
        self.selection.set(None);
        offset.y = match navigation {
            Navigation::PageUp => offset.y + height,
            Navigation::PageDown => offset.y - height,
            Navigation::Up => offset.y + px(42.),
            Navigation::Down => offset.y - px(42.),
            Navigation::Left | Navigation::Right => {
                let step = if matches!(navigation, Navigation::Left) {
                    42.
                } else {
                    -42.
                };
                offset.x = (offset.x + px(step)).clamp(-scroll.max_offset().x, Pixels::ZERO);
                offset.y
            }
            Navigation::Home => return self.go_to(0),
            Navigation::End => {
                self.selected.set(self.layout.pages.len().checked_sub(1));
                -scroll.max_offset().y
            }
        }
        .clamp(-scroll.max_offset().y, Pixels::ZERO);
        scroll.set_offset(offset);
    }

    pub(crate) fn render(
        &mut self,
        doc: &Document,
        cache: &mut PageCache,
        thumbnails: &[RenderRequest],
        overlays: Overlays<'_>,
        window: &mut Window,
        cx: &Context<Workspace>,
    ) -> AnyElement {
        let Overlays {
            palette: p,
            find,
            reader_focused,
            area_tool,
            tool,
            inline_text,
            image,
            comment,
            mut note,
            selection_panel,
        } = overlays;
        let scroll = self.scrollbar.handle().clone();
        let viewport = scroll.bounds();
        if let Some(fit) = self.fit
            && viewport.size.width > INSET * 2.
            && viewport.size.height > INSET * 2.
        {
            self.set_scale(
                self.fit_scale(fit, viewport.size),
                &doc.info.pages,
                viewport.size,
                None,
            );
        }
        if viewport.size.width > Pixels::ZERO
            && viewport.size.height > Pixels::ZERO
            && let Some(position) = self.pending_position.take()
        {
            self.restore_position(position);
        }
        self.scroll_drag(tool, doc, cache, window, cx);
        let offset = scroll.offset();
        let continuous = self.mode == PageMode::Continuous;
        let visible = if continuous {
            self.layout.visible(-offset.y, viewport.size.height)
        } else {
            self.spread()
        };
        if let Some(selected) = self.selected.get()
            && viewport.size.height > Pixels::ZERO
            && !visible.contains(&selected)
        {
            self.selected.set(None);
        }
        let density = window.scale_factor();
        let scale = self.layout.scale * density;
        if offset.y != self.previous_y {
            self.down = offset.y < self.previous_y;
            self.previous_y = offset.y;
        }
        let extent = self.extent(viewport.size);
        let view = Bounds::new(Point::default() - offset, viewport.size);
        let rasters: Vec<_> = visible
            .clone()
            .map(|index| {
                let bounds = self.page_bounds(index, viewport.size);
                sharp_requests(
                    index,
                    &doc.info.pages[index],
                    bounds,
                    view,
                    scale,
                    density,
                    self.rotation,
                )
            })
            .collect();
        let requested: Vec<_> = rasters.iter().flatten().copied().collect();
        cache.update(
            doc,
            RasterPlan {
                visible: visible.clone(),
                sharp: &requested,
                scale,
                down: self.down,
                rotation: self.rotation,
                thumbnails,
            },
            window,
            cx,
        );
        let show_toolbar = note.is_none()
            && tool == Tool::Select
            && !self.input.text_dragging()
            && (doc.allows_copying() || doc.allows_annotation());
        let mut toolbar_anchor: Option<Bounds<Pixels>> = None;
        let a11y = window.is_a11y_active();
        let current = a11y.then(|| self.current()).flatten();
        let generation = doc.edit_generation();
        let mut announcement = None;
        let pages = visible
            .zip(rasters)
            .map(|(index, rasters)| {
                let bounds = self.page_bounds(index, viewport.size);
                let info = &doc.info.pages[index];
                let text = cache.text(index);
                let page = div()
                    .id(("pdf-page", index))
                    .absolute()
                    .top(bounds.top())
                    .left(bounds.left())
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .bg(p.paper)
                    .shadow_sm()
                    .overflow_hidden();
                let mut page = self
                    .page_input(
                        page,
                        PageInput {
                            doc: doc.id,
                            page: index,
                            info: info.clone(),
                            text: text.clone(),
                            rotation: self.rotation,
                            tool,
                            scale: self.layout.scale,
                        },
                        cx,
                    )
                    .test_support();
                if a11y {
                    let label = accessibility::page_name(index, info, doc.info.pages.len());
                    let content = cache.accessible_text(doc, index);
                    let focused = reader_focused && current == Some(index);
                    if focused {
                        announcement = content.announcement(&label);
                    }
                    let id = doc.id;
                    let page_size = [info.width, info.height];
                    let rotation = self.rotation;
                    let scale = self.layout.scale;
                    // Keep the text provider beside overlays. An inline
                    // editor's runs belong to its own provider.
                    page = page.child(
                        div()
                            .id("pdf-page-text")
                            .absolute()
                            .inset(Pixels::ZERO)
                            .role(Role::Document)
                            .accessibility_id(format!("pdf-page-{}", index + 1))
                            .aria_label(label)
                            .when(focused, |page| page.aria_active_descendant())
                            .when_some(content.description(), |page, description| {
                                page.aria_description(description)
                            })
                            .on_a11y_action(
                                AccessibleAction::Focus,
                                shell::accessibility::listen(cx, move |workspace, window, cx| {
                                    workspace.focus_page(id, generation, index, false, window, cx);
                                }),
                            )
                            .on_a11y_action(
                                AccessibleAction::ScrollIntoView,
                                shell::accessibility::listen(cx, move |workspace, window, cx| {
                                    workspace.focus_page(id, generation, index, true, window, cx);
                                }),
                            )
                            .a11y_synthetic_children(move |tree| {
                                content.write(tree, generation, page_size, scale, rotation);
                            }),
                    );
                }
                page = page.children(cache.page_layers(
                    index,
                    info,
                    &rasters,
                    density,
                    self.rotation,
                    cx,
                ));
                let marks = find
                    .into_iter()
                    .flat_map(|find| find.marks((doc.id, doc.edit_generation()), index));
                page = page.children(marks.filter_map(|(rect, active)| {
                    let color = if active {
                        p.markup.opacity(0.55)
                    } else {
                        p.highlight.opacity(0.55)
                    };
                    Some(mark_rect(self.rotation.rect(rect, info), self.layout.scale)?.bg(color))
                }));
                if tool.selects_text()
                    && let (Some(text), Some(selection)) = (&text, self.text_selection())
                {
                    let range = selection.glyphs(index, text);
                    let rects = text.line_rects(range);
                    page = page.children(
                        rects
                            .iter()
                            .filter_map(|&rect| self.text_mark(rect, tool, info, p)),
                    );
                    if show_toolbar {
                        let screen_rect = |rect| {
                            let [left, top, right, bottom] = self
                                .rotation
                                .rect(rect, info)
                                .map(|value| px(value * self.layout.scale));
                            Bounds::from_corners(
                                bounds.origin + point(left, top),
                                bounds.origin + point(right, bottom),
                            )
                        };
                        for line in rects
                            .into_iter()
                            .map(screen_rect)
                            .filter(|line| view.intersects(line))
                        {
                            if let Some(anchor) = &mut toolbar_anchor {
                                let top = anchor.top().min(line.top());
                                anchor.size.height = anchor.bottom().max(line.bottom()) - top;
                                anchor.origin.y = top;
                            } else {
                                let above = text
                                    .line_rects(0..text.glyphs.len())
                                    .into_iter()
                                    .map(screen_rect)
                                    .filter(|previous| previous.center().y < line.center().y)
                                    .max_by_key(|line| line.center().y);
                                let mut anchor = line;
                                if let Some(above) = above {
                                    anchor.origin.y = above.top();
                                    anchor.size.height = line.bottom() - above.top();
                                }
                                toolbar_anchor = Some(anchor);
                            }
                        }
                    }
                } else if let Some(points) = self.input.ink_preview(index) {
                    let shape = pdfcraft_engine::Shape::Ink {
                        strokes: Vec::new(),
                    };
                    let style = pdfcraft_engine::Style::default_for(&shape);
                    let [r, g, b] = style.color.map(|value| value as f32);
                    let color = Rgba { r, g, b, a: 1. };
                    let width = px(style.width as f32 * self.layout.scale);
                    let rotation = self.rotation;
                    page = page.child(
                        div()
                            .id("pdf-ink-preview")
                            .test_support()
                            .absolute()
                            .inset(Pixels::ZERO)
                            .child(
                                canvas(
                                    |_, _, _| (),
                                    move |bounds, (), window, _| {
                                        let mut path = PathBuilder::stroke(width);
                                        for (index, point_) in points.into_iter().enumerate() {
                                            let [x, y] = rotation.point(point_, [1., 1.]);
                                            let at = bounds.origin
                                                + point(
                                                    bounds.size.width * x,
                                                    bounds.size.height * y,
                                                );
                                            if index == 0 {
                                                path.move_to(at);
                                            } else {
                                                path.line_to(at);
                                            }
                                        }
                                        if let Ok(path) = path.build() {
                                            window.paint_path(path, color);
                                        }
                                    },
                                )
                                .absolute()
                                .inset(Pixels::ZERO),
                            ),
                    );
                } else if !matches!(
                    tool,
                    Tool::Comment(
                        crate::tool::CommentTool::Markup(_) | crate::tool::CommentTool::Ink
                    )
                ) && (tool != Tool::Select || area_tool)
                    && self.input.annotation_hit().is_none()
                    && let Some(selection) =
                        self.selection().filter(|selection| selection.page == index)
                    && let Some(area) = mark_rect(
                        self.rotation.rect(selection.rect(info), info),
                        self.layout.scale,
                    )
                {
                    page = page.child(area.bg(p.selection.opacity(0.65)));
                }
                if let Some(outline) = image.as_ref().filter(|outline| outline.page == index)
                    && let Some(area) =
                        mark_rect(self.rotation.rect(outline.view, info), self.layout.scale)
                {
                    page = page.child(area.border(metrics::SEPARATOR).border_color(p.accent_ink));
                }
                if tool == Tool::Select
                    && let Some(outline) = comment.as_ref().filter(|outline| outline.page == index)
                {
                    let scale = self.layout.scale;
                    let outline = self
                        .input
                        .annotation_hit()
                        .and_then(|hit| {
                            let region = self.selection().filter(|region| region.page == index)?;
                            hit.preview([
                                (region.end[0] - region.start[0]) * info.width,
                                (region.end[1] - region.start[1]) * info.height,
                            ])
                        })
                        .unwrap_or(*outline);
                    let rect = self.rotation.rect(outline.view, info);
                    if let Some(area) = mark_rect(rect, scale) {
                        page = page.child(
                            area.id(("pdf-comment-outline", index))
                                .test_support()
                                .border(metrics::SEPARATOR)
                                .border_color(p.accent_ink),
                        );
                    }
                    page = page.children(outline.handles().enumerate().map(|(i, (_, pnt))| {
                        let [x, y] = self.rotation.point(pnt, [info.width, info.height]);
                        div()
                            .id(("pdf-comment-handle", i))
                            .test_support()
                            .absolute()
                            .left(px(x * scale - 3.))
                            .top(px(y * scale - 3.))
                            .size(px(6.))
                            .bg(p.paper)
                            .border(metrics::SEPARATOR)
                            .border_color(p.accent_ink)
                    }));
                } else if tool == Tool::Select
                    && let Some(hover) = self
                        .input
                        .hovered_annotation
                        .get()
                        .filter(|hover| hover.page == index)
                    && let Some(area) =
                        mark_rect(self.rotation.rect(hover.view, info), self.layout.scale)
                {
                    page = page.child(
                        area.border(metrics::SEPARATOR)
                            .border_color(p.accent.opacity(0.55)),
                    );
                }
                if let Some(draft) = inline_text.as_ref().filter(|draft| draft.page == index) {
                    let [left, top, right, _] = self.rotation.rect(draft.view, info);
                    let scale = self.layout.scale;
                    page = page.child(
                        div()
                            .id(("pdf-inline-editor", index))
                            .test_support()
                            .absolute()
                            .top(px(top * scale))
                            .left(px(left * scale))
                            .w(px((right - left) * scale)
                                .max(metrics::FORM_LABEL)
                                .min(bounds.size.width - px(left * scale)))
                            .bg(p.paper)
                            .border(metrics::SEPARATOR)
                            .border_color(p.accent_ink)
                            .child(
                                Textarea::new(draft.input)
                                    .accessibility_id("pdf-text-replacement")
                                    .aria_label(tr("pdf-text-replacement")),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    );
                }
                let mut page =
                    page.children(doc.info.annotations.iter().filter_map(|annotation| {
                        let note = annotation
                            .contents
                            .as_ref()
                            .filter(|text| !text.trim().is_empty())?;
                        if annotation.page != index {
                            return None;
                        }
                        let [left, bottom, right, top] = annotation.shown_rect(info.rotation);
                        let a = info.user_to_view(left, bottom);
                        let b = info.user_to_view(right, top);
                        let rect = [
                            a[0].min(b[0]),
                            a[1].min(b[1]),
                            a[0].max(b[0]),
                            a[1].max(b[1]),
                        ];
                        comment_tip(
                            self.rotation.rect(rect, info),
                            self.layout.scale,
                            annotation.index,
                            note.clone().into(),
                        )
                    }));
                if note.as_ref().is_some_and(|note| note.page == index) {
                    use shell::interaction::{OverlayPlacement, floating_overlay};
                    let note = note.take().expect("note on this page");
                    let [left, top, right, bottom] = self
                        .rotation
                        .rect(note.anchor, info)
                        .map(|value| px(value * self.layout.scale));
                    let marker = metrics::ICON + metrics::S8;
                    if note.pending {
                        page = page.child(
                            div()
                                .absolute()
                                .left(left)
                                .top(top)
                                .size(marker)
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(p.highlight)
                                .rounded(metrics::RADIUS)
                                .child(shell::widgets::icon(
                                    shell::icons::regular::COMMENT,
                                    metrics::ICON,
                                    black(),
                                )),
                        );
                    }
                    let anchor_size = if note.pending {
                        size(marker, marker)
                    } else {
                        size(right - left, bottom - top)
                    };
                    page = page.child(floating_overlay(
                        OverlayPlacement::Beside,
                        move |bounds, _| {
                            Some(Bounds::new(bounds.origin + point(left, top), anchor_size))
                        },
                        note.content,
                    ));
                }
                page
            })
            .collect::<Vec<_>>();

        let pane = div()
            .relative()
            .flex_1()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .child(
                div()
                    .id(("pdf-scroll", doc.id.0))
                    .test_support()
                    .absolute()
                    .inset(Pixels::ZERO)
                    .overflow_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .relative()
                            .w(extent.width)
                            .h(extent.height.max(viewport.size.height))
                            .on_scroll(cx.listener(|workspace, event: &ScrollEvent, window, cx| {
                                let pressed = if cfg!(target_os = "macos") {
                                    event.modifiers.platform
                                } else {
                                    event.modifiers.control
                                };
                                if pressed {
                                    let delta = f32::from(event.delta.pixel_delta(px(24.)).y);
                                    workspace
                                        .zoom(Zoom::At((delta * 0.008).exp(), event.position), cx);
                                    window.prevent_default();
                                    cx.stop_propagation();
                                }
                            }))
                            .on_pinch(cx.listener(|workspace, event: &PinchEvent, _, cx| {
                                workspace.zoom(Zoom::At(1. + event.delta, event.position), cx);
                                cx.stop_propagation();
                            }))
                            .children(pages),
                    ),
            )
            .when_some(announcement, |pane, announcement| {
                pane.child(
                    div()
                        .id("pdf-page-text-status")
                        .accessibility_id("pdf-page-text-status")
                        .absolute()
                        .role(Role::Status)
                        .aria_label(announcement.clone())
                        .aria_value(announcement)
                        .a11y_synthetic_children(|tree| {
                            tree.parent_node().set_live(accesskit::Live::Polite)
                        }),
                )
            })
            .child(self.scrollbar.overlay())
            .on_prepaint(move |_, window, _| {
                if viewport != scroll.bounds() || offset != scroll.offset() {
                    window.request_animation_frame();
                }
            });
        let pane = pane.when_some(toolbar_anchor, |pane, anchor| {
            use shell::interaction::{OverlayPlacement, floating_overlay};
            let content = selection_panel.map_or_else(
                || Self::selection_toolbar(doc, p, cx),
                |panel| panel.into_any_element(),
            );
            let scroll = self.scrollbar.handle().clone();
            pane.child(floating_overlay(
                OverlayPlacement::AboveSelection,
                move |bounds, _| {
                    Some(Bounds::new(
                        bounds.origin + scroll.offset() + anchor.origin,
                        anchor.size,
                    ))
                },
                content,
            ))
        });
        let pane = self
            .pane_input(pane, tool, cx)
            .id("pdf-surface")
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|workspace, _, window, cx| {
                    workspace.focus_reader(window, cx);
                }),
            );
        self.text_menu(pane, doc.allows_copying(), doc.allows_annotation(), cx)
    }

    fn set_scroll(&self, at: Point<Pixels>) {
        let scroll = self.scrollbar.handle();
        let viewport = scroll.bounds().size;
        let extent = self.extent(viewport);
        let x = at.x.clamp(
            Pixels::ZERO,
            (extent.width - viewport.width).max(Pixels::ZERO),
        );
        let y = at.y.clamp(
            Pixels::ZERO,
            (extent.height - viewport.height).max(Pixels::ZERO),
        );
        scroll.set_offset(point(-x, -y));
    }

    fn extent(&self, viewport: Size<Pixels>) -> Size<Pixels> {
        if self.mode == PageMode::Continuous {
            return self.layout.extent(viewport);
        }
        let spread = self.spread_extent(self.spread());
        size(spread.width.max(viewport.width), spread.height)
    }

    fn page_bounds(&self, index: usize, viewport: Size<Pixels>) -> Bounds<Pixels> {
        if self.mode == PageMode::Continuous {
            return self.layout.page_bounds(index, viewport);
        }
        let spread = self.spread();
        let extent = self.spread_extent(spread.clone());
        let left = self.layout.pages[spread.start..index].iter().fold(
            (viewport.width - extent.width).max(Pixels::ZERO) / 2. + INSET,
            |left, page| left + page.size.width + GAP,
        );
        Bounds::new(point(left, INSET), self.layout.pages[index].size)
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn benchmark_position(&self, page: usize, fraction: f32) {
        let scroll = self.scrollbar.handle();
        let placement = &self.layout.pages[page];
        scroll.set_offset(point(
            scroll.offset().x,
            -(placement.top - INSET + placement.size.height * fraction),
        ));
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn benchmark_rasters(
        &self,
        cache: &PageCache,
        pages: &[PageInfo],
        density: f32,
    ) -> (bool, bool, usize) {
        let scroll = self.scrollbar.handle();
        let scale = self.layout.scale * density;
        let size = scroll.bounds().size;
        let view = Bounds::new(Point::default() - scroll.offset(), size);
        let visible = self.layout.visible(view.origin.y, size.height);
        let first = visible
            .clone()
            .next()
            .is_some_and(|page| cache.has_backdrop(page, self.rotation));
        let sharp = first
            && visible.clone().all(|index| {
                sharp_requests(
                    index,
                    &pages[index],
                    self.page_bounds(index, size),
                    view,
                    scale,
                    density,
                    self.rotation,
                )
                .into_iter()
                .all(|request| cache.image(request).is_some_and(|image| image.is_some()))
            });
        let blanks = visible
            .filter(|&page| !cache.has_backdrop(page, self.rotation))
            .count();
        (first, sharp, blanks)
    }

    pub(crate) fn current(&self) -> Option<usize> {
        if self.mode != PageMode::Continuous {
            return self
                .selected
                .get()
                .filter(|page| *page < self.layout.pages.len())
                .or_else(|| self.spread().next());
        }
        let scroll = self.scrollbar.handle();
        let y = -scroll.offset().y;
        let height = scroll.bounds().size.height;
        self.selected
            .get()
            .filter(|page| self.layout.visible(y, height).contains(page))
            .or_else(|| self.layout.current(y, height))
    }

    pub(crate) fn percent(&self) -> u32 {
        (self.layout.scale / ACTUAL_SIZE * 100.).round() as u32
    }
}

#[cfg(all(target_os = "macos", feature = "layout-capture"))]
impl Reader {
    pub(crate) fn capture_viewport(&self) -> Bounds<Pixels> {
        self.scrollbar.handle().bounds()
    }

    pub(crate) fn capture_place_near_top(&self, at: Pixels) {
        let scroll = self.scrollbar.handle();
        let offset = scroll.offset();
        self.set_scroll(point(
            -offset.x,
            -offset.y + at - scroll.bounds().top() - px(16.),
        ));
    }

    pub(crate) fn capture_point(&self, info: &PageInfo, at: [f32; 2]) -> Point<Pixels> {
        let scroll = self.scrollbar.handle();
        let viewport = scroll.bounds();
        let page = self.page_bounds(0, viewport.size);
        let [x, y] = self.rotation.point(at, [info.width, info.height]);
        viewport.origin
            + scroll.offset()
            + page.origin
            + point(px(x * self.layout.scale), px(y * self.layout.scale))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Pixels, point, px, size};
    use pdfcraft_render::PageInfo;
    use shell::metrics;

    use super::{Fit, GAP, INSET, Layout, Reader, Rotation};

    #[test]
    fn paged_modes_keep_the_current_page_and_navigate_by_spread() {
        use super::{Navigation, PageMode, Reader};

        let mut reader = Reader::new(&[page(612., 792.), page(792., 612.), page(612., 792.)]);
        reader.set_mode(PageMode::Single);
        reader.go_to(1);
        assert_eq!(reader.current(), Some(1));
        assert_eq!(reader.spread(), 1..2);
        reader.set_mode(PageMode::TwoPages);
        assert_eq!(reader.current(), Some(1));
        assert_eq!(reader.spread(), 0..2);
        reader.navigate(Navigation::PageDown);
        assert_eq!(reader.current(), Some(2));
        assert_eq!(reader.spread(), 2..3);
        reader.navigate(Navigation::PageDown);
        assert_eq!(reader.spread(), 2..3);
        reader.navigate(Navigation::PageUp);
        assert_eq!(reader.spread(), 0..2);
    }

    fn page(width: f32, height: f32) -> PageInfo {
        PageInfo {
            width,
            height,
            label: String::new(),
            crop: [0., 0., width, height],
            rotation: 0,
        }
    }

    #[test]
    fn mixed_page_sizes_and_visible_range() {
        let layout = Layout::new(
            &[page(100., 220.), page(240., 120.), page(100., 110.)],
            2.,
            Rotation::Upright,
        );
        assert_eq!(layout.pages[0].size, size(px(200.), px(440.)));
        assert_eq!(layout.pages[1].size, size(px(480.), px(240.)));
        assert_eq!(layout.pages[1].top, INSET + px(440.) + GAP);
        assert_eq!(layout.visible(Pixels::ZERO, px(100.)), 0..1);
        assert_eq!(layout.visible(layout.pages[1].top - GAP, GAP), 1..1);
        assert_eq!(
            layout.visible(layout.pages[1].top - GAP - metrics::S2, GAP + metrics::S4),
            0..2
        );
        assert_eq!(layout.current(layout.pages[1].top - GAP, px(100.)), Some(1));
        assert_eq!(
            layout.current(layout.size.height - px(180.), px(180.)),
            Some(2)
        );
    }

    #[test]
    fn fit_width_uses_the_widest_page() {
        let reader = Reader::new(&[page(100., 200.), page(200., 100.)]);
        let scale = reader.fit_scale(Fit::Width, size(INSET * 2. + px(300.), px(900.)));
        assert_eq!(scale, 1.5);
    }

    #[test]
    fn zoom_preserves_the_point_under_the_pointer() {
        let pages = [page(180., 330.), page(200., 440.)];
        let old = Layout::new(&pages, 1., Rotation::Upright);
        let new = Layout::new(&pages, 2., Rotation::Upright);
        let viewport = size(px(160.), px(220.));
        let offset = point(px(40.), old.pages[1].top - px(50.));
        let cursor = point(px(60.), px(120.));
        let next = new.keep_anchor(&old, offset, viewport, Some(cursor));
        let old_local = offset + cursor - old.page_bounds(1, viewport).origin;
        let new_local = next + cursor - new.page_bounds(1, viewport).origin;
        assert_eq!(new_local, old_local * 2.);
        let next = new.keep_anchor(&old, offset, viewport, None);
        assert_eq!(
            next.y - new.pages[0].top,
            (offset.y - old.pages[0].top) * 2.
        );
    }
}
