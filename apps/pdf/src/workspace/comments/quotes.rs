use std::collections::{BTreeMap, HashMap};

use gpui_kit::{Context, SharedString, Task};
use pdfcraft_engine::{DocId, Document};
use pdfcraft_render::{Annotation, PageInfo, PageRenderer, PageText, RenderConfig, quad_contains};

use crate::reader::text_request;

use super::Workspace;

#[derive(Default)]
pub(super) struct Quotes {
    key: Option<(DocId, u64)>,
    text: HashMap<(usize, usize), SharedString>,
    task: Option<Task<()>>,
}

impl Quotes {
    pub(super) fn close(&mut self, id: DocId) {
        if self.key.is_some_and(|(doc, _)| doc == id) {
            *self = Self::default();
        }
    }

    pub(super) fn get(
        &self,
        id: DocId,
        generation: u64,
        page: usize,
        index: usize,
    ) -> Option<SharedString> {
        (self.key == Some((id, generation)))
            .then(|| self.text.get(&(page, index)).cloned())
            .flatten()
    }

    pub(super) fn refresh(
        &mut self,
        doc: &Document,
        config: RenderConfig,
        cx: &mut Context<Workspace>,
    ) {
        let key = (doc.id, doc.edit_generation());
        if self.key == Some(key) {
            return;
        }
        *self = Self {
            key: Some(key),
            ..Self::default()
        };
        if !doc.allows_copying() {
            return;
        }
        let mut pages = BTreeMap::new();
        for annotation in &doc.info.annotations {
            if annotation.is_comment()
                && !annotation.grouped
                && needs_quote(annotation)
                && let Some(info) = doc.info.pages.get(annotation.page)
            {
                let (_, marks) = pages
                    .entry(annotation.page)
                    .or_insert_with(|| (info.clone(), Vec::new()));
                marks.push((annotation.index, annotation.rect, annotation.quads.clone()));
            }
        }
        if pages.is_empty() {
            return;
        }
        let bytes = doc.display.clone();
        self.task = Some(cx.spawn(async move |entity, cx| {
            let (send, results) = async_channel::bounded(2);
            let worker = cx.background_executor().spawn(async move {
                let mut renderer = PageRenderer::new(bytes, config);
                for (page, (info, marks)) in pages {
                    if send.is_closed() {
                        return;
                    }
                    let Some(text) = renderer.render(text_request(page)).text else {
                        continue;
                    };
                    let quotes: Vec<_> = marks
                        .into_iter()
                        .filter_map(|(index, rect, quads)| {
                            let text = marked_text(&text, &info, rect, &quads)?;
                            Some(((page, index), SharedString::from(text)))
                        })
                        .collect();
                    if !quotes.is_empty() && send.send(quotes).await.is_err() {
                        return;
                    }
                }
            });
            while let Ok(quotes) = results.recv().await {
                let _ = entity.update(cx, |workspace, cx| {
                    let cache = &mut workspace.comments.quotes;
                    if cache.key == Some(key) {
                        cache.text.extend(quotes);
                        cx.notify();
                    }
                });
            }
            worker.await;
        }));
    }
}

fn needs_quote(annotation: &Annotation) -> bool {
    matches!(
        annotation.subtype.as_str(),
        "Highlight" | "Underline" | "StrikeOut" | "Squiggly"
    ) && annotation
        .contents
        .as_ref()
        .is_none_or(|text| text.trim().is_empty())
}

fn marked_text(
    text: &PageText,
    page: &PageInfo,
    rect: [f32; 4],
    quads: &[[f32; 8]],
) -> Option<String> {
    let mut glyphs = Vec::new();
    if quads.is_empty() {
        glyphs = text.glyphs_in(super::super::content::display_rect(
            page,
            rect.map(f64::from),
        ));
    }
    for quad in quads {
        let rect = quad.as_chunks::<2>().0.iter().fold(
            [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ],
            |[left, top, right, bottom], &[x, y]| {
                let [x, y] = page.user_to_view(x, y);
                [left.min(x), top.min(y), right.max(x), bottom.max(y)]
            },
        );
        glyphs.extend(text.glyphs_in(rect).into_iter().filter(|&index| {
            let [left, top, right, bottom] = text.glyphs[index].rect;
            let [x, y] = page.view_to_user((left + right) * 0.5, (top + bottom) * 0.5);
            quad_contains(quad, x, y)
        }));
    }
    glyphs.sort_unstable();
    glyphs.dedup();
    let mut quote = String::new();
    let mut whole = Vec::new();
    let mut remaining = glyphs.as_slice();
    while let Some((&first, rest)) = remaining.split_first() {
        if text.glyphs[first].text.trim().is_empty() {
            remaining = rest;
            continue;
        }
        let (start, end) = text.word_at(first).expect("marked glyph");
        let count = remaining.partition_point(|&index| index <= end);
        let (marked, rest) = remaining.split_at(count);
        remaining = rest;
        if first == start && count == end - start + 1 {
            whole.extend_from_slice(marked);
        } else {
            // A quad can stop inside a word. Omit the fragment without quoting
            // the letters outside the mark to complete it.
            append_words(&mut quote, text, &whole);
            whole.clear();
            if !quote.ends_with('…') {
                quote.push('…');
            }
        }
    }
    append_words(&mut quote, text, &whole);
    (!quote.is_empty()).then_some(quote)
}

fn append_words(quote: &mut String, text: &PageText, glyphs: &[usize]) {
    if glyphs.is_empty() {
        return;
    }
    for word in text.column_text(glyphs).split_whitespace() {
        if !quote.is_empty() {
            quote.push(' ');
        }
        quote.push_str(word);
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_engine::{Edit, Markup, NewAnnotation, Session, Shape, Style};

    use super::*;

    #[test]
    fn markup_quotes_only_the_glyphs_under_its_quads_in_reading_order() {
        let mut session = Session::new();
        let bytes = session
            .create_from_text("Test", "First unmarked last")
            .unwrap();
        let info = pdfcraft_render::inspect(bytes.clone(), None).unwrap();
        let page = &info.pages[0];
        let mut renderer = PageRenderer::new(bytes.clone(), RenderConfig::default());
        let text = renderer.render(text_request(0)).text.unwrap();
        let quad = |word| {
            let range = text.find(word).pop().expect("marked word");
            let rect = text.line_rects(range)[0];
            page.view_rect_to_quad(rect).map(|value| value as f32)
        };
        let quads = [quad("last"), quad("First"), quad("last")];
        assert_eq!(
            marked_text(&text, page, [0.; 4], &quads).as_deref(),
            Some("First last"),
        );
        assert_eq!(
            marked_text(&text, page, [0.; 4], &[quad("First unmarked las")]).as_deref(),
            Some("First unmarked…"),
        );
        assert_eq!(
            marked_text(&text, page, [0.; 4], &[quad("rst unmarked")]).as_deref(),
            Some("… unmarked"),
        );
        assert_eq!(marked_text(&text, page, [0.; 4], &[]), None);

        let id = session.open("Test", None, bytes, None).unwrap();
        let shape = Shape::TextMarkup {
            kind: Markup::Highlight,
            quads: quads.into_iter().map(|quad| quad.map(f64::from)).collect(),
        };
        session
            .apply(
                id,
                Edit::AddAnnotation(NewAnnotation {
                    page: 0,
                    style: Style::default_for(&shape),
                    shape,
                    contents: String::new(),
                    author: "Test".into(),
                }),
            )
            .unwrap();
        let saved = session.save_bytes(id).unwrap();
        let info = pdfcraft_render::inspect(saved.clone(), None).unwrap();
        let [annotation] = info.annotations.as_slice() else {
            panic!("expected exactly one saved annotation");
        };
        assert!(needs_quote(annotation));
        let text = PageRenderer::new(saved, RenderConfig::default())
            .render(text_request(0))
            .text
            .unwrap();
        assert_eq!(
            marked_text(&text, &info.pages[0], annotation.rect, &annotation.quads).as_deref(),
            Some("First last"),
        );
    }
}
