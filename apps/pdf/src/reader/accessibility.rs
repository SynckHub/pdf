use std::{ops::Range, sync::Arc};

use fluent_bundle::FluentArgs;
use gpui_kit::{
    A11ySubtreeBuilder, SharedString,
    accesskit::{Affine, Node, Rect, Role, TextDirection},
};
use pdfcraft_render::{PageInfo, PageText, text::TextGlyph};
use unicode_bidi::{BidiClass, bidi_class};
use unicode_segmentation::UnicodeSegmentation;

use crate::l10n::{tr, tr_args};

use super::rotation::Rotation;

#[derive(Clone)]
pub(super) enum PageContent {
    Loading,
    Unavailable,
    Empty,
    Text(Arc<[Run]>),
}

impl PageContent {
    pub(super) fn from_text(text: &PageText) -> Self {
        if text.glyphs.iter().all(|glyph| glyph.text.trim().is_empty()) {
            return if text.truncated {
                Self::Unavailable
            } else {
                Self::Empty
            };
        }
        Self::Text(runs(text).into())
    }

    pub(super) fn description(&self) -> Option<SharedString> {
        Some(tr(match self {
            Self::Loading => "pdf-page-text-loading",
            Self::Unavailable => "pdf-page-text-unavailable",
            Self::Empty => "pdf-page-text-empty",
            Self::Text(_) => return None,
        }))
    }

    pub(super) fn announcement(&self, label: &SharedString) -> Option<SharedString> {
        if matches!(self, Self::Loading) {
            return None;
        }
        let mut args = FluentArgs::new();
        args.set("page", label.as_ref());
        Some(if let Some(status) = self.description() {
            args.set("status", status.as_ref());
            tr_args("pdf-page-text-status", &args)
        } else {
            tr_args("pdf-page-text-ready", &args)
        })
    }

    #[cfg(test)]
    pub(super) fn transcript(&self) -> Option<String> {
        let Self::Text(runs) = self else { return None };
        Some(runs.iter().filter_map(|run| run.node.value()).collect())
    }

    pub(super) fn write(
        &self,
        tree: &mut A11ySubtreeBuilder<'_>,
        generation: u64,
        page_size: [f32; 2],
        scale: f32,
        rotation: Rotation,
    ) {
        let parent = tree.parent_node();
        parent.set_read_only();
        let Self::Text(runs) = self else { return };
        let Some(bounds) = parent.bounds() else {
            return;
        };
        let transform = page_transform(bounds, page_size, scale, rotation);
        for (index, run) in runs.iter().enumerate() {
            let mut node = run.node.clone();
            node.set_transform(transform);
            if index > 0 && runs[index - 1].line == run.line {
                node.set_previous_on_line(tree.synthetic_node_id((generation, index - 1)));
            }
            if runs
                .get(index + 1)
                .is_some_and(|next| next.line == run.line)
            {
                node.set_next_on_line(tree.synthetic_node_id((generation, index + 1)));
            }
            tree.push_child(tree.synthetic_node_id((generation, index)), node);
        }
    }
}

pub(super) fn page_name(index: usize, page: &PageInfo, count: usize) -> SharedString {
    let mut args = FluentArgs::new();
    args.set("page", index + 1);
    if page.label.is_empty() || page.label == (index + 1).to_string() {
        tr_args("page-number", &args)
    } else {
        args.set("label", page.label.as_str());
        args.set("count", count);
        tr_args("labelled-page-indicator", &args)
    }
}

fn page_transform(bounds: Rect, page_size: [f32; 2], scale: f32, rotation: Rotation) -> Affine {
    // The same PDF view-space rotation used for the painted selection. GPUI
    // provides the page origin after prepaint, including the scroll offset.
    let [x, y] = rotation.point([0., 0.], page_size);
    let [a, b] = rotation.direction([1., 0.]);
    let [c, d] = rotation.direction([0., 1.]);
    let scale = f64::from(scale);
    Affine::new([
        a * scale,
        b * scale,
        c * scale,
        d * scale,
        bounds.x0 + f64::from(x) * scale,
        bounds.y0 + f64::from(y) * scale,
    ])
}

pub(super) struct Run {
    node: Node,
    line: u32,
}

fn runs(page: &PageText) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut start = 0;
    while start < page.glyphs.len() {
        let line = page.line_of[start];
        let end = start
            + page.line_of[start..]
                .iter()
                .take_while(|&&id| id == line)
                .count();
        let mut run = RunBuilder::new(direction(&page.glyphs[start]));
        for index in start..end {
            let glyph = &page.glyphs[index];
            let rect = glyph_rect(glyph);
            if index > start && page.space_before[index] {
                run.separator(' ', rect);
            }
            let direction = direction(glyph);
            if direction != run.direction && !glyph.text.chars().all(is_neutral) {
                runs.extend(run.finish(line));
                run = RunBuilder::new(direction);
            }
            run.push(&glyph.text, rect);
        }
        if end < page.glyphs.len() {
            run.separator('\n', None);
        }
        runs.extend(run.finish(line));
        start = end;
    }
    runs
}

fn glyph_rect(glyph: &TextGlyph) -> Option<Rect> {
    let [x0, y0, x1, y1] = glyph.rect.map(f64::from);
    (glyph.rect.iter().all(|v| v.is_finite()) && x0 <= x1 && y0 <= y1)
        .then(|| Rect::new(x0, y0, x1, y1))
}

fn is_neutral(ch: char) -> bool {
    !matches!(
        bidi_class(ch),
        BidiClass::L | BidiClass::R | BidiClass::AL | BidiClass::EN | BidiClass::AN
    )
}

fn direction(glyph: &TextGlyph) -> TextDirection {
    let [mut x, mut y] = glyph.direction;
    // PdfCraft has already put RTL glyphs in logical order. Their drawn
    // advance still points along the original visual baseline.
    if glyph
        .text
        .chars()
        .find(|&ch| !is_neutral(ch))
        .is_some_and(|ch| matches!(bidi_class(ch), BidiClass::R | BidiClass::AL))
    {
        x = -x;
        y = -y;
    }
    if x.abs() >= y.abs() {
        if x < 0. {
            TextDirection::RightToLeft
        } else {
            TextDirection::LeftToRight
        }
    } else if y < 0. {
        TextDirection::BottomToTop
    } else {
        TextDirection::TopToBottom
    }
}

// Project onto the reading axis. Distances increase in reading direction.
fn interval(rect: Rect, direction: TextDirection) -> [f64; 2] {
    match direction {
        TextDirection::LeftToRight => [rect.x0, rect.x1],
        TextDirection::RightToLeft => [-rect.x1, -rect.x0],
        TextDirection::TopToBottom => [rect.y0, rect.y1],
        TextDirection::BottomToTop => [-rect.y1, -rect.y0],
    }
}

struct RunBuilder {
    direction: TextDirection,
    value: String,
    // Each entry ends at a byte boundary in value. More than one glyph can
    // contribute to a grapheme, and a ligature can cover several graphemes.
    glyphs: Vec<(usize, Option<Rect>)>,
}

impl RunBuilder {
    fn new(direction: TextDirection) -> Self {
        Self {
            direction,
            value: String::new(),
            glyphs: Vec::new(),
        }
    }

    fn push(&mut self, text: &str, rect: Option<Rect>) {
        if !text.is_empty() {
            self.value.push_str(text);
            self.glyphs.push((self.value.len(), rect));
        }
    }

    fn separator(&mut self, separator: char, next: Option<Rect>) {
        let rect = self.glyphs.last().and_then(|&(_, rect)| rect).map(|rect| {
            let end = interval(rect, self.direction)[1];
            let next = next.map_or(end, |next| interval(next, self.direction)[0].max(end));
            match self.direction {
                TextDirection::LeftToRight => Rect::new(end, rect.y0, next, rect.y1),
                TextDirection::RightToLeft => Rect::new(-next, rect.y0, -end, rect.y1),
                TextDirection::TopToBottom => Rect::new(rect.x0, end, rect.x1, next),
                TextDirection::BottomToTop => Rect::new(rect.x0, -next, rect.x1, -end),
            }
        });
        self.push(separator.encode_utf8(&mut [0; 4]), rect);
    }

    fn finish(self, line: u32) -> Vec<Run> {
        let spans = self
            .value
            .grapheme_indices(true)
            .flat_map(|(start, grapheme)| character_spans(start, grapheme));
        let mut glyphs = self.glyphs.into_iter().peekable();
        let mut words = self.value.unicode_word_indices().peekable();
        let mut characters = Vec::new();
        for span in spans {
            let starts_word = words.peek().is_some_and(|&(start, _)| start < span.end);
            while words.peek().is_some_and(|&(start, _)| start < span.end) {
                words.next();
            }
            let mut rect: Option<Rect> = None;
            while let Some(&(end, glyph)) = glyphs.peek() {
                if let Some(glyph) = glyph {
                    rect = Some(rect.map_or(glyph, |rect| rect.union(glyph)));
                }
                if end > span.end {
                    break;
                }
                glyphs.next();
                if end == span.end {
                    break;
                }
            }
            characters.push(Character {
                end: span.end,
                starts_word,
                rect,
            });
        }
        let mut start = 0;
        characters
            .chunks(256)
            .map(|characters| {
                let end = characters.last().expect("nonempty chunk").end;
                let node = text_node(&self.value[start..end], start, characters, self.direction);
                start = end;
                Run { node, line }
            })
            .collect()
    }
}

struct Character {
    end: usize,
    starts_word: bool,
    rect: Option<Rect>,
}

fn text_node(
    value: &str,
    mut start: usize,
    characters: &[Character],
    direction: TextDirection,
) -> Node {
    let mut node = Node::new(Role::TextRun);
    node.set_value(value);
    node.set_character_lengths(
        characters
            .iter()
            .map(|character| {
                let length = character.end - start;
                start = character.end;
                length as u8
            })
            .collect::<Vec<_>>(),
    );
    node.set_word_starts(
        characters
            .iter()
            .enumerate()
            .filter(|(_, c)| c.starts_word)
            .map(|(index, _)| index as u8)
            .collect::<Vec<_>>(),
    );
    node.set_text_direction(direction);
    if characters.iter().all(|c| c.rect.is_some())
        && let Some(bounds) = characters
            .iter()
            .filter_map(|c| c.rect)
            .reduce(|a, b| a.union(b))
    {
        node.set_bounds(bounds);
        let origin = interval(bounds, direction)[0];
        let (positions, widths): (Vec<_>, Vec<_>) = characters
            .iter()
            .filter_map(|c| c.rect)
            .map(|rect| {
                let [start, end] = interval(rect, direction);
                ((start - origin) as f32, (end - start) as f32)
            })
            .unzip();
        node.set_character_positions(positions);
        node.set_character_widths(widths);
    }
    node
}

// AccessKit encodes each character's UTF-8 length as a byte. A pathological
// grapheme can exceed that limit. Keep its spelling and split at scalar boundaries.
fn character_spans(start: usize, grapheme: &str) -> impl Iterator<Item = Range<usize>> {
    let mut offset = 0;
    std::iter::from_fn(move || {
        if offset == grapheme.len() {
            return None;
        }
        let mut end = (offset + usize::from(u8::MAX)).min(grapheme.len());
        while !grapheme.is_char_boundary(end) {
            end -= 1;
        }
        let span = start + offset..start + end;
        offset = end;
        Some(span)
    })
}

#[cfg(test)]
mod tests;
