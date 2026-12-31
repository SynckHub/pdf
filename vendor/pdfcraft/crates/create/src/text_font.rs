//! The font a text document is set in: standard Helvetica, or, for text Helvetica can't draw, the
//! bundled Inter face (`pdfcraft_fonts::document_latin_fonts`), which every build has and which
//! carries the Latin, Greek and Cyrillic letters WinAnsiEncoding lacks. Text Helvetica draws is
//! set in Helvetica exactly as before.

use std::{collections::BTreeSet, sync::Arc};

use krilla::{
    geom::Point,
    text::{Font, GlyphId, KrillaGlyph},
};
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use pdfcraft_fonts::pdf::Metrics;
use pdfcraft_fonts::{helvetica_width, literal, win_ansi};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
};

use crate::CreateError;

/// The bundled face, Regular.
fn face() -> Option<&'static pdfcraft_fonts::EmbeddedFace> {
    pdfcraft_fonts::document_latin_fonts(false).into_iter().next()
}

/// Line breaks, tabs and form feeds lay the text out; they are not drawn.
fn layout(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\t' | '\u{c}')
}

/// The character the bundled face draws for `c`: a soft hyphen as a hyphen, as Helvetica draws it
/// (Inter has no glyph for it).
pub(crate) fn drawn_as(c: char) -> char {
    if c == '\u{ad}' { '-' } else { c }
}

/// The line (1-based, lines split at `\n`) and character of the first one the bundled face can't
/// draw, or `None` when it draws all of `text`.
pub(crate) fn first_missing(text: &str) -> Option<(usize, char)> {
    let face = face();
    let draws = |s: &str| !s.chars().any(char::is_control) && face.is_some_and(|f| pdfcraft_fonts::embedding::covers(f.bytes, s));
    let mut buf = [0u8; 4];
    text.split('\n').enumerate().find_map(|(i, line)| {
        // A whole line at once; the character only for a line the face can't draw.
        let drawn: String = line.chars().filter(|c| !layout(*c)).map(drawn_as).collect();
        if draws(&drawn) {
            return None;
        }
        line.chars().find(|&c| !layout(c) && !draws(drawn_as(c).encode_utf8(&mut buf))).map(|c| (i + 1, c))
    })
}

/// The refusal for text with `c` on `line`, which neither Helvetica nor the bundled face can draw.
pub(crate) fn undrawable_message(line: usize, c: char) -> String {
    format!(
        "neither Helvetica nor the bundled Inter face can draw \"{}\" (U+{:04X}) in the text (line {line}); only Latin, Greek and Cyrillic letters can be written there for now",
        c.escape_debug(),
        u32::from(c)
    )
}

/// The font a text document is set in.
pub struct TextFont {
    font: ObjRef,
    /// The bundled face's metrics; `None` for Helvetica.
    inter: Option<Metrics>,
}

impl TextFont {
    /// Standard Helvetica in WinAnsiEncoding, added to `doc`.
    pub(crate) fn helvetica(doc: &mut Document) -> Self {
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("Type1"));
        font.set(b"BaseFont".to_vec(), Object::name("Helvetica"));
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
        Self { font: doc.add(font), inter: None }
    }

    /// The bundled face, embedded in `doc` once for every page.
    pub(crate) fn inter(doc: &mut Document) -> Result<Self, CreateError> {
        let face = face().ok_or_else(|| CreateError::Invalid("this build has no bundled Latin, Greek and Cyrillic face".into()))?;
        let mut fonts = Dict::new();
        let name = pdfcraft_fonts::embedding::embed(doc, &mut fonts, face.bytes, face.family).map_err(CreateError::Invalid)?;
        let font = fonts.reference(name.as_bytes()).ok_or_else(|| CreateError::Invalid("the bundled face could not be added".into()))?;
        let dict = doc.dict(&Object::Ref(font)).ok_or_else(|| CreateError::Invalid("the bundled face could not be read".into()))?;
        Ok(Self { font, inter: Some(Metrics::from_dict(doc, &dict)) })
    }

    /// The font object every page names.
    pub fn font(&self) -> ObjRef {
        self.font
    }

    /// The advance of `s` at `size`; characters the face lacks count as nothing ([`Self::show`]
    /// refuses them).
    pub fn width(&self, s: &str, size: f64) -> f64 {
        match &self.inter {
            None => helvetica_width(s, size),
            Some(m) => self.encode(s).map_or(0.0, |codes| m.codes(&codes).iter().map(|(code, _)| m.width(*code)).sum::<f64>() * size),
        }
    }

    /// The string operand that shows `line`. Helvetica writes what WinAnsiEncoding can't hold as
    /// `?`, so its callers check first; the bundled face refuses a character it lacks.
    pub(crate) fn show(&self, line: &str) -> Result<Vec<u8>, CreateError> {
        let Some(_) = &self.inter else { return Ok(literal(&win_ansi(line))) };
        let codes =
            self.encode(line).ok_or_else(|| CreateError::Invalid(format!("the bundled Inter face can't draw \"{}\"", line.escape_debug())))?;
        let mut out = Vec::with_capacity(codes.len().saturating_mul(2).saturating_add(2));
        out.push(b'<');
        for b in codes {
            out.extend_from_slice(format!("{b:02X}").as_bytes());
        }
        out.push(b'>');
        Ok(out)
    }

    /// String bytes in the font's encoding, before PDF string escaping.
    pub fn encode(&self, text: &str) -> Option<Vec<u8>> {
        let text: String = text.chars().map(drawn_as).collect();
        self.inter.as_ref()?.encode(&text)
    }

    /// Add a single Inter subset covering the supplied characters. Krilla builds the PDF font
    /// and glyph mapping. Import only the font resources from its temporary page.
    pub fn subset(doc: &mut Document, chars: impl IntoIterator<Item = char>) -> Result<Self, CreateError> {
        let fail = || CreateError::Invalid("could not embed the bundled Inter font subset".into());
        let face = face().ok_or_else(fail)?;
        let source = FontRef::new(face.bytes).map_err(|_| fail())?;
        let cmap = source.charmap();
        let advances = source.glyph_metrics(Size::unscaled(), LocationRef::default());
        let font = Font::new(face.bytes.into(), 0).ok_or_else(fail)?;
        let text: String = chars.into_iter().filter(|&c| !layout(c)).map(drawn_as).chain([' ']).collect::<BTreeSet<_>>().into_iter().collect();
        let glyphs = text
            .char_indices()
            .map(|(at, c)| {
                let id = cmap.map(c).filter(|id| id.to_u32() != 0).ok_or_else(|| CreateError::Invalid(undrawable_message(1, c)))?;
                let advance = advances.advance_width(id).ok_or_else(fail)? / font.units_per_em();
                Ok(KrillaGlyph::new(GlyphId::new(id.to_u32()), advance, 0., 0., 0., at..at + c.len_utf8(), None))
            })
            .collect::<Result<Vec<_>, CreateError>>()?;
        let mut donor = krilla::Document::new();
        let mut page = donor.start_page();
        let mut surface = page.surface();
        surface.draw_glyphs(Point::from_xy(10., 20.), &glyphs, font, &text, 10., false);
        surface.finish();
        page.finish();
        let bytes = donor.finish().map_err(|_| fail())?;
        let donor = Document::open(Arc::new(bytes)).map_err(|_| fail())?;
        let pages = pdfcraft_model::pages(&donor);
        let resources = donor.dict(pages.first().and_then(|p| p.dict.get(b"Resources")).ok_or_else(fail)?).ok_or_else(fail)?;
        let fonts = donor.dict(resources.get(b"Font").ok_or_else(fail)?).ok_or_else(fail)?;
        let (_, source_font) = fonts.iter().next().filter(|_| fonts.len() == 1).ok_or_else(fail)?;
        let font = pdfcraft_organize::import_value(doc, &donor, source_font).map_err(|_| fail())?.as_ref().ok_or_else(fail)?;
        let dict = doc.dict(&Object::Ref(font)).ok_or_else(fail)?;
        let metrics = Metrics::from_dict(doc, &dict);
        metrics.encode(&text).ok_or_else(fail)?;
        Ok(Self { font, inter: Some(metrics) })
    }
}
