use std::hash::{DefaultHasher, Hash, Hasher};

use fluent_bundle::FluentArgs;
use gpui_kit::SharedString;
use pdfcraft_compare::Word;
use pdfcraft_engine::{DocId, Session, ocr::PlacedWord};
use pdfcraft_render::RenderRequest;
use shell::l10n::key;

use crate::{
    l10n::{tr, tr_args},
    ocr::{self, Progress, Scan},
};

use super::{Cancellation, Diagnostic, Failure, VisualSource};

pub(super) struct Page {
    pub words: Vec<Word>,
    pub fingerprint: u64,
}

pub(super) fn pages(
    session: &Session,
    id: DocId,
    cancel: &Cancellation,
    progress: Option<&async_channel::Sender<Progress>>,
) -> Result<Vec<Page>, Failure> {
    let doc = session.get(id).expect("comparison source");
    let mut scans = Vec::new();
    let mut pages = Vec::with_capacity(doc.info.pages.len());
    let mut extracted = doc.words_by_page();
    for page in 0..doc.info.pages.len() {
        cancel.check()?;
        let words = extracted
            .next()
            .expect("one result per page")
            .map_err(|error| page_error(&doc.name, page, error))?;
        if words.is_empty() && !doc.page_images(page).is_empty() {
            scans.push(page);
        }
        pages.push(Page {
            words,
            fingerprint: 0,
        });
    }

    cancel.check()?;
    if let Some(scan) = Scan::read_only(session, id, &scans) {
        let mut steps = scan.job.steps();
        for page in scans {
            cancel.check()?;
            let shot = steps
                .next_page()
                .expect("one OCR result per scan")
                .map_err(|skipped| {
                    page_error(
                        &doc.name,
                        page,
                        skipped
                            .skipped
                            .unwrap_or_else(|| tr("compare-ocr-empty").into()),
                    )
                })?;
            cancel.check()?;
            let words = ocr::read_words(shot, scan.language.as_deref(), &cancel.0, progress);
            cancel.check()?;
            pages[page].words = words
                .map_err(|error| ocr_error(&doc.name, page, error))?
                .into_iter()
                .map(|word| scanned_word(page, word))
                .collect();
        }
    }

    let mut raster = None;
    for (page, extracted) in pages.iter_mut().enumerate() {
        cancel.check()?;
        let mut hash = DefaultHasher::new();
        extracted.words.is_empty().hash(&mut hash);
        if extracted.words.is_empty() {
            // Textless pictures and blank pages can still be exact visual anchors.
            let image = raster
                .get_or_insert_with(|| VisualSource::new(session, id).renderer())
                .render(RenderRequest {
                    page,
                    scale: 0.25,
                    ..Default::default()
                });
            if let Some(error) = image.error {
                return Err(page_error(&doc.name, page, error).into());
            }
            image.width.hash(&mut hash);
            image.height.hash(&mut hash);
            image.rgba.hash(&mut hash);
        } else {
            for word in &extracted.words {
                word.text.hash(&mut hash);
            }
        }
        extracted.fingerprint = hash.finish();
    }
    Ok(pages)
}

fn scanned_word(page: usize, word: PlacedWord) -> Word {
    let [x, y] = word.origin;
    let [u, v] = word.across;
    let [a, b] = word.up;
    Word {
        text: word.text,
        page,
        rect: [
            x + u.min(0.) + a.min(0.),
            y + v.min(0.) + b.min(0.),
            x + u.max(0.) + a.max(0.),
            y + v.max(0.) + b.max(0.),
        ],
    }
}

fn page_error(name: &str, page: usize, error: impl Into<SharedString>) -> SharedString {
    let error = error.into();
    let mut args = FluentArgs::new();
    args.set("page", page + 1);
    args.set("name", name);
    args.set("error", error.as_ref());
    tr_args("compare-page-error", &args)
}

fn ocr_error(name: &str, page: usize, error: ocr::Error) -> Failure {
    let mut args = FluentArgs::new();
    let message = match error {
        ocr::Error::Platform(detail) => {
            args.set("name", name.to_owned());
            args.set("page", page + 1);
            return Failure::Ocr(Box::new(Diagnostic::new(
                key("compare-ocr-error"),
                args,
                detail,
            )));
        }
        ocr::Error::Language(language) => {
            args.set("language", language);
            tr_args("pdf-ocr-language", &args)
        }
        ocr::Error::Empty => tr("compare-ocr-empty"),
        ocr::Error::Cancelled => tr("compare-cancelled"),
    };
    page_error(name, page, message).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_vision_failure_keeps_native_details_out_of_the_summary() {
        let detail = "TextRecognition.CRImageReaderError code 1";
        let Failure::Ocr(diagnostic) =
            ocr_error("Exhibit.pdf", 2, ocr::Error::Platform(detail.into()))
        else {
            panic!("OCR failure should have a diagnostic");
        };
        assert_eq!(
            diagnostic.summary(),
            "Could not recognize text on page 3 of “Exhibit.pdf”."
        );
        assert_eq!(diagnostic.detail(), detail);
    }
}
