use std::sync::Arc;

use gpui_kit::SharedString;

use pdfcraft_compare::{Kind, Word, compare, visual_regions};
use pdfcraft_engine::{DocId, Document, Session};
use pdfcraft_render::{PageInfo, PageRenderer, RenderConfig, RenderRequest};
use shell::palette::CommandFamily;

use crate::l10n::tr;

use super::{Cancellation, align, compare_error, source};

pub(super) type Rect = [f32; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChangeKind {
    Text(Kind),
    PageAdded,
    PageRemoved,
    PageMoved,
    Appearance,
}

impl ChangeKind {
    pub(super) fn label(self) -> gpui_kit::SharedString {
        tr(match self {
            Self::Text(Kind::Inserted) => "compare-insertion",
            Self::Text(Kind::Deleted) => "compare-deletion",
            Self::Text(Kind::Replaced) => "compare-replacement",
            Self::PageAdded => "compare-page-added",
            Self::PageRemoved => "compare-page-removed",
            Self::PageMoved => "compare-page-moved",
            Self::Appearance => "compare-appearance",
        })
    }

    pub(super) fn color(self, side: usize) -> CommandFamily {
        match self {
            Self::Text(Kind::Inserted) | Self::PageAdded => CommandFamily::Green,
            Self::Text(Kind::Deleted) | Self::PageRemoved => CommandFamily::Red,
            Self::Text(Kind::Replaced) => [CommandFamily::Red, CommandFamily::Green][side],
            Self::PageMoved | Self::Appearance => CommandFamily::Blue,
        }
    }
}

#[derive(Default)]
pub(super) struct Side {
    pub(super) text: String,
    /// First and last physical page, inclusive.
    pub(super) pages: Option<(usize, usize)>,
    pub(super) marks: Vec<Mark>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Mark {
    pub(super) row: usize,
    /// View-space rectangle, as fractions of the displayed page.
    pub(super) rect: Rect,
}

pub(super) struct Change {
    pub(super) kind: ChangeKind,
    pub(super) row: usize,
    pub(super) sides: [Side; 2],
}

pub(super) type PagePair = [Option<usize>; 2];

pub(super) struct Comparison {
    pub(super) rows: Arc<[PagePair]>,
    pub(super) text: Vec<Change>,
}

impl Comparison {
    pub(super) fn build(
        session: &Session,
        ids: [DocId; 2],
        cancel: &Cancellation,
        progress: Option<&async_channel::Sender<crate::ocr::Progress>>,
    ) -> Result<Self, super::Failure> {
        cancel.check()?;
        let docs = ids.map(|id| session.get(id).expect("comparison source"));
        for doc in docs {
            doc.check_copying().map_err(compare_error)?;
        }
        if docs[0].bytes == docs[1].bytes {
            return Ok(Self {
                rows: (0..docs[0].info.pages.len())
                    .map(|page| [Some(page); 2])
                    .collect(),
                text: Vec::new(),
            });
        }
        let pages = [
            source::pages(session, ids[0], cancel, progress)?,
            source::pages(session, ids[1], cancel, progress)?,
        ];
        let rows = align::align([&pages[0], &pages[1]], cancel)?;
        let mut page_rows = docs.map(|doc| vec![0; doc.info.pages.len()]);
        for (row, aligned) in rows.iter().enumerate() {
            for (side, page) in aligned.pages.into_iter().enumerate() {
                if let Some(page) = page {
                    page_rows[side][page] = row;
                }
            }
        }

        let mut text = Vec::new();
        let mut run = Vec::new();
        for (row, &align::AlignedRow { pages: pair, moved }) in rows.iter().enumerate() {
            cancel.check()?;
            let [Some(a), Some(b)] = pair else {
                let kind = if pair[0].is_some() {
                    ChangeKind::PageRemoved
                } else {
                    ChangeKind::PageAdded
                };
                text.push(Change::page(kind, row, pair));
                continue;
            };
            let exact = pages[0][a].fingerprint == pages[1][b].fingerprint;
            if exact || moved {
                text.extend(diff_run(&run, &pages, docs, &page_rows));
                run.clear();
            }
            if moved {
                text.push(Change::page(ChangeKind::PageMoved, row, pair));
                if !exact {
                    text.extend(diff_run(&[[a, b]], &pages, docs, &page_rows));
                }
            } else if !exact {
                run.push([a, b]);
            }
        }
        text.extend(diff_run(&run, &pages, docs, &page_rows));
        cancel.check()?;
        text.sort_by_key(|change| change.row);
        Ok(Self {
            rows: rows.into_iter().map(|row| row.pages).collect(),
            text,
        })
    }
}

impl Change {
    fn page(kind: ChangeKind, row: usize, pair: PagePair) -> Self {
        Self {
            kind,
            row,
            sides: pair.map(|page| Side {
                pages: page.map(|page| (page, page)),
                ..Default::default()
            }),
        }
    }
}

fn diff_run(
    run: &[[usize; 2]],
    pages: &[Vec<source::Page>; 2],
    docs: [&Document; 2],
    page_rows: &[Vec<usize>; 2],
) -> Vec<Change> {
    let Some(first) = run.first() else {
        return Vec::new();
    };
    let words = [0, 1].map(|side| {
        run.iter()
            .flat_map(|pair| {
                let page = pair[side];
                let info = &docs[side].info.pages[page];
                pages[side][page]
                    .words
                    .iter()
                    .map(|word| diff_word(word, info))
            })
            .collect::<Vec<_>>()
    });
    let changes = compare(&words[0], &words[1]);
    changes
        .changes
        .into_iter()
        .map(|change| {
            let sides = [(0, change.old), (1, change.new)].map(|(side, difference)| {
                let (start, end) = if words[side].is_empty() {
                    (first[side], first[side])
                } else {
                    (difference.page, difference.last_page)
                };
                Side {
                    text: difference.text,
                    pages: Some((start, end)),
                    marks: difference
                        .rects
                        .into_iter()
                        .map(|rect| diff_mark(rect, &page_rows[side]))
                        .collect(),
                }
            });
            let row = sides
                .iter()
                .flat_map(|side| side.marks.iter().map(|mark| mark.row))
                .min()
                .unwrap_or(page_rows[0][first[0]]);
            Change {
                kind: ChangeKind::Text(change.kind),
                row,
                sides,
            }
        })
        .collect()
}

// PdfCraft merges nearby word boxes without returning a page for each rectangle.
// Put each page in a separate band of the diff's coordinate space so a merged
// rectangle still identifies its physical page, even across a page break.
const PAGE_UNIT: f64 = 1024.;
const PAGE_STRIDE: f64 = PAGE_UNIT * 2.;

fn diff_word(word: &Word, info: &PageInfo) -> Word {
    let [x0, y0, x1, y1] = word.rect.map(|coord| coord as f32);
    let [a, b] = info.user_to_view(x0, y0);
    let [c, d] = info.user_to_view(x1, y1);
    let x = |v: f32| f64::from((v / info.width).clamp(0., 1.)) * PAGE_UNIT;
    let y = |v: f32| {
        word.page as f64 * PAGE_STRIDE + f64::from(1. - (v / info.height).clamp(0., 1.)) * PAGE_UNIT
    };
    Word {
        text: word.text.clone(),
        page: word.page,
        rect: [x(a.min(c)), y(b.max(d)), x(a.max(c)), y(b.min(d))],
    }
}

fn diff_mark([left, bottom, right, top]: [f64; 4], page_rows: &[usize]) -> Mark {
    let page = (bottom / PAGE_STRIDE) as usize;
    let base = page as f64 * PAGE_STRIDE;
    Mark {
        row: page_rows[page],
        rect: [
            (left / PAGE_UNIT) as f32,
            (1. - (top - base) / PAGE_UNIT) as f32,
            (right / PAGE_UNIT) as f32,
            (1. - (bottom - base) / PAGE_UNIT) as f32,
        ],
    }
}

pub(super) struct VisualSource {
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
}

impl VisualSource {
    pub(super) fn new(session: &Session, id: DocId) -> Self {
        Self {
            bytes: session.get(id).expect("comparison source").display.clone(),
            config: session.render_config(id).expect("comparison render config"),
        }
    }

    pub(super) fn renderer(self) -> PageRenderer {
        PageRenderer::new(self.bytes, self.config)
    }
}

pub(super) fn appearance(
    sources: [VisualSource; 2],
    rows: &[PagePair],
    cancel: &Cancellation,
) -> Result<Vec<Change>, SharedString> {
    cancel.check()?;
    if sources[0].bytes == sources[1].bytes {
        return Ok(Vec::new());
    }
    let mut renderers = sources.map(VisualSource::renderer);
    let mut changes = Vec::new();
    for (row, &pair) in rows.iter().enumerate() {
        let [Some(a), Some(b)] = pair else { continue };
        cancel.check()?;
        let old = renderers[0].render(RenderRequest {
            page: a,
            scale: 1.0,
            ..Default::default()
        });
        cancel.check()?;
        let new = renderers[1].render(RenderRequest {
            page: b,
            scale: 1.0,
            ..Default::default()
        });
        if let Some(error) = old.error.or(new.error) {
            return Err(compare_error(error));
        }
        let regions = visual_regions(
            (&new.rgba, new.width, new.height),
            (&old.rgba, old.width, old.height),
            24,
        );
        if !regions.is_empty() {
            let marks: Vec<_> = regions
                .into_iter()
                .map(|[l, t, r, b]| Mark {
                    row,
                    rect: [
                        l as f32 / new.width as f32,
                        t as f32 / new.height as f32,
                        r as f32 / new.width as f32,
                        b as f32 / new.height as f32,
                    ],
                })
                .collect();
            let mut change = Change::page(ChangeKind::Appearance, row, pair);
            [change.sides[0].marks, change.sides[1].marks] = [marks.clone(), marks];
            changes.push(change);
        }
    }
    cancel.check()?;
    Ok(changes)
}
