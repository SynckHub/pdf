use std::{collections::HashSet, sync::Arc};

use async_channel::Sender;
use pdfcraft_engine::{
    DocId, Edit, Session,
    ocr::{OcrJob, OcrSettings, OcrShot, PlacedWord, StrategyOutcome},
};
use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RequestKind};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::Native;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use self::windows::Native;

mod queue;
pub(crate) use queue::{Cancellation, Progress};

#[derive(Debug)]
pub(crate) enum Error {
    Platform(String),
    Language(String),
    Empty,
    Cancelled,
}

pub(crate) struct Scan {
    pub language: Option<String>,
    pub job: OcrJob,
    text_probe: Option<(PageRenderer, HashSet<usize>)>,
}

impl Scan {
    pub fn new(session: &Session, id: DocId, pages: &[usize]) -> Option<Self> {
        let doc = session.get(id)?;
        if !doc.allows_modification() {
            return None;
        }
        let mut scan = Self::read_only(session, id, pages)?;
        let text_only: HashSet<_> = scan
            .job
            .pages
            .iter()
            .copied()
            .filter(|&page| doc.page_images(page).is_empty())
            .collect();
        if !text_only.is_empty() {
            scan.text_probe = Some((
                PageRenderer::new(
                    doc.bytes.clone(),
                    RenderConfig {
                        password: doc.password.as_deref().map(Arc::from),
                        hide_comments: true,
                        ..Default::default()
                    },
                ),
                text_only,
            ));
        }
        Some(scan)
    }

    pub fn read_only(session: &Session, id: DocId, pages: &[usize]) -> Option<Self> {
        let doc = session.get(id)?;
        if pages.is_empty() {
            return None;
        }
        let language = doc
            .initial_view()
            .language
            .filter(|tag| !tag.trim().is_empty());
        let job = session.ocr_job(
            id,
            pages,
            OcrSettings {
                auto_rotate: true,
                skip_text_pages: false,
                ..Default::default()
            },
        )?;
        Some(Self {
            language,
            job,
            text_probe: None,
        })
    }

    #[cfg(target_os = "macos")]
    pub fn warm_up_job(session: &Session, id: DocId, page: usize) -> Option<Self> {
        if queue::started() || session.get(id)?.page_images(page).is_empty() {
            return None;
        }
        let scan = Self::read_only(session, id, &[page])?;
        queue::claim_warm_up().then_some(scan)
    }

    #[cfg(target_os = "macos")]
    pub async fn warm_up(self) -> Result<(), Error> {
        let shot = self.job.steps().next_page().ok_or(Error::Empty)?;
        let mut shot = shot.map_err(|page| Error::Platform(page.skipped.unwrap_or_default()))?;
        let image = shot.take_image().ok_or(Error::Empty)?;
        queue::recognize(
            image,
            self.language.as_deref(),
            &Cancellation::default(),
            None,
        )
        .await?;
        Ok(())
    }

    /// Keep image-bearing pages so Make Searchable can fill gaps in a
    /// partial text layer. A text-only page needs no raster or recognition.
    pub fn skip_text_only_pages(&mut self, cancel: &Cancellation) {
        let Some((mut renderer, text_only)) = self.text_probe.take() else {
            return;
        };
        self.job.pages.retain(|&page| {
            if cancel.is_cancelled() {
                return false;
            }
            if !text_only.contains(&page) {
                return true;
            }
            let result = renderer.render(RenderRequest {
                page,
                kind: RequestKind::Text,
                ..Default::default()
            });
            !result.text.is_some_and(|text| {
                !text.truncated
                    && text
                        .glyphs
                        .iter()
                        .any(|glyph| !glyph.text.trim().is_empty())
            })
        });
    }
}

pub(crate) async fn read(
    mut shot: OcrShot,
    language: Option<&str>,
    cancel: &Cancellation,
    progress: Option<&Sender<Progress>>,
) -> Result<Vec<PlacedWord>, Error> {
    let outcome = recognize_shot(&mut shot, language, cancel, progress).await?;
    Ok(shot.place_with_word_spaces(outcome).words)
}

pub(crate) fn read_words(
    mut shot: OcrShot,
    language: Option<&str>,
    cancel: &Cancellation,
    progress: Option<&Sender<Progress>>,
) -> Result<Vec<PlacedWord>, Error> {
    let outcome =
        futures_lite::future::block_on(recognize_shot(&mut shot, language, cancel, progress))?;
    Ok(shot.place(Ok(outcome)).words)
}

async fn recognize_shot(
    shot: &mut OcrShot,
    language: Option<&str>,
    cancel: &Cancellation,
    progress: Option<&Sender<Progress>>,
) -> Result<StrategyOutcome, Error> {
    let image = shot.take_image().ok_or(Error::Empty)?;
    let lines = queue::recognize(image, language, cancel, progress).await?;
    Ok(StrategyOutcome {
        lines: lines.to_vec(),
        ..Default::default()
    })
}

pub(crate) fn searchable_layer(pages: Vec<(usize, Vec<PlacedWord>)>) -> Edit {
    Edit::Batch {
        label: "Recognize text".into(),
        edits: pages
            .into_iter()
            .filter(|(_, words)| !words.is_empty())
            .map(|(page, words)| Edit::AddOcrText { page, words })
            .collect(),
    }
}

// OCR engines list specific locales. A PDF may give only the primary language,
// or use a regional spelling the platform recognizer doesn't distinguish.
fn language_index(available: &[String], tag: &str) -> Option<usize> {
    available
        .iter()
        .position(|locale| locale.eq_ignore_ascii_case(tag))
        .or_else(|| {
            let primary = tag.split('-').next()?;
            available.iter().position(|locale| {
                locale
                    .split('-')
                    .next()
                    .is_some_and(|part| part.eq_ignore_ascii_case(primary))
            })
        })
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
