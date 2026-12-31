//! What is done to each file on its own: a copy that is searchable, smaller,
//! clean, protected or marked, or the same in another format.

use pdfcraft_cos::{Document, SaveOptions, write_full};
use pdfcraft_engine::{
    BatesSpan, EditError, HIDDEN,
    camera_clean::Look,
    compare::OfficeFormat,
    export::{Exporter, ImageFormat, extract_images},
    optimize::Preset,
    scan_clean::ScanCleanSettings,
};
use pdfcraft_redact::{RedactError, sanitize::remove_hidden};
use pdfcraft_render::{PageRenderer, RenderConfig, check_pages};

use fluent_bundle::FluentValue;

use super::{
    make::{Bytes, File, Made, Work, apply, copy_name},
    straighten::{scans, straighten},
    table::size_text,
    *,
};
use crate::ocr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Format {
    #[default]
    Word,
    PowerPoint,
    Text,
    Png,
    Jpeg,
    /// The pictures on the pages, as they are in the PDF.
    Pictures,
}

impl Format {
    /// A file for each page or each picture.
    pub fn makes_pictures(self) -> bool {
        matches!(self, Self::Png | Self::Jpeg | Self::Pictures)
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Word => "docx",
            Self::PowerPoint => "pptx",
            Self::Text => "txt",
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Pictures => "",
        }
    }
}

/// How the pages of a scan are cleaned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Cleaning {
    /// How white the paper gets, up to 100.
    pub strength: u8,
    pub straighten: bool,
    /// Pages that were photographed: only the sheet stays.
    pub photos: bool,
}

pub(super) fn hidden_label(what: Hidden) -> &'static str {
    match what {
        Hidden::Metadata => key("tools-hidden-metadata"),
        Hidden::Attachments => key("tools-hidden-attachments"),
        Hidden::Comments => key("tools-hidden-comments"),
        Hidden::FormFields => key("tools-hidden-fields"),
        Hidden::HiddenText => key("tools-hidden-text"),
        Hidden::HiddenLayers => key("tools-hidden-layers"),
        Hidden::Bookmarks => key("tools-hidden-bookmarks"),
        Hidden::LinksActionsScripts => key("tools-hidden-links"),
        Hidden::PrivateData => key("tools-hidden-private"),
    }
}

/// The number of a page, with as many digits as the last one has.
fn numbered(stem: &str, number: usize, last: usize) -> String {
    let digits = last.to_string().len();
    format!("{stem} {number:0digits$}")
}

pub(super) fn copy(
    session: &mut Session,
    job: &Job,
    file: &File,
    numbers: Option<BatesSpan>,
    work: &Work,
) -> Made<Vec<Output>> {
    let note = |label: &str, args: &[(&'static str, FluentValue)]| {
        let mut all = FluentArgs::new();
        all.set("name", file.name.clone());
        for (name, value) in args {
            all.set(*name, value.clone());
        }
        work.note(tr_args(label, &all));
    };
    if let Job::Export { format, dpi } = job {
        return export(session, file, *format, *dpi, work, &note);
    }
    let id = session.open(&file.name, None, file.bytes.clone(), file.password)?;
    let all = || (0..file.count).collect::<Vec<_>>();
    let bytes = match job {
        Job::Searchable => {
            let layer = read_scans(session, id, file, work)?;
            if layer.is_none() {
                note("tools-note-searchable", &[]);
            }
            apply(session, id, layer.into_iter().collect())?
        }
        Job::Reduce { smallest } => {
            let settings = match smallest {
                true => Preset::Mobile,
                false => Preset::Standard,
            }
            .settings();
            let optimized = session.optimize_job(id, &settings, &[])?;
            let (bytes, _) = optimized.run(|_| !work.cancel.is_cancelled())?;
            if bytes.len() < file.bytes.len() {
                check_pages(bytes.clone(), file.password, file.count)?;
                let sizes = [&file.bytes, &bytes].map(|bytes| size_text(bytes.len() as u64));
                let [before, after] = sizes.map(|size| size.to_string());
                note(
                    "tools-note-reduced",
                    &[("before", before.into()), ("after", after.into())],
                );
                bytes
            } else {
                note("tools-note-not-reduced", &[]);
                file.bytes.clone()
            }
        }
        Job::Clean(cleaning) => clean(session, id, file, *cleaning, work, &note)?,
        Job::Protect(protection) => apply(session, id, vec![Edit::Protect(protection.clone())])?,
        Job::Watermark(settings) => {
            let mark = Edit::AddWatermark {
                pages: file.used.clone(),
                settings: settings.clone(),
                replace: false,
                file: None,
            };
            apply(session, id, vec![mark])?
        }
        Job::Bates { format, .. } => {
            let first = numbers.map_or(format.start, |numbers| numbers.first);
            let mark = Edit::AddHeaderFooter {
                pages: all(),
                settings: format.settings(first),
                replace: false,
            };
            apply(session, id, vec![mark])?
        }
        Job::Flatten { comments, fields } => {
            let flat = Edit::Flatten {
                comments: *comments,
                fields: *fields,
            };
            apply(session, id, vec![flat])?
        }
        Job::Hidden(which) => {
            let doc = session.get(id).expect("opened above");
            if doc.is_signed() {
                return Err(EditError::Signed.into());
            }
            if !doc.allows_modification() {
                return Err(EditError::NotPermitted("changes to the document").into());
            }
            // Not saved by the session: that would write the time into it again.
            let mut document = Document::open_with_password(file.bytes.clone(), file.password)?;
            let found = match remove_hidden(&mut document, which) {
                Err(RedactError::NothingToApply) => Vec::new(),
                found => found?,
            };
            let found: Vec<_> = found
                .into_iter()
                .map(|(what, _)| tr(hidden_label(what)).to_string())
                .collect();
            match found.is_empty() {
                true => note("tools-note-nothing-hidden", &[]),
                false => note("tools-note-hidden", &[("what", found.join(", ").into())]),
            }
            let bytes = Arc::new(write_full(&document, &SaveOptions::default())?);
            check_pages(bytes.clone(), file.password, file.count)?;
            bytes
        }
        _ => unreachable!("only for what makes copies"),
    };
    session.close(id);
    let name = match (job, numbers) {
        (Job::Bates { format, by_number }, Some(span)) if *by_number => span_name(format, span),
        _ => copy_name(job, &file.stem),
    };
    Ok(vec![Output {
        name,
        extension: "pdf",
        bytes,
    }])
}

/// `ABC000001-ABC000012`, as produced files are called.
pub(super) fn span_name(format: &BatesFormat, span: BatesSpan) -> String {
    let [first, last] = [span.first, span.last].map(|number| format.label(number));
    let name = match first == last {
        true => first,
        false => format!("{first}-{last}"),
    };
    name.replace(['/', '\\', ':'], "-")
}

/// The words of the pages that are pictures, to lie unseen on them.
fn read_scans(session: &Session, id: DocId, file: &File, work: &Work) -> Made<Option<Edit>> {
    let Some(mut scan) = ocr::Scan::new(session, id, &file.used) else {
        return Err(EditError::NotPermitted("changes to the document").into());
    };
    scan.skip_text_only_pages(&work.cancel);
    let language = scan.language.take();
    let pages = scan.job.pages.clone();
    let mut steps = scan.job.steps();
    let mut read = Vec::new();
    for page in pages {
        work.go_on()?;
        let failed = |error: String| {
            let mut args = FluentArgs::new();
            args.set("page", page + 1);
            io::Error::other(format!("{}: {error}", tr_args("page-number", &args)))
        };
        let words = match steps.next_page() {
            Some(Ok(shot)) => ocr::read_words(shot, language.as_deref(), &work.cancel, None),
            Some(Err(page)) => return Err(failed(page.skipped.unwrap_or_default()).into()),
            None => break,
        };
        match words {
            Ok(words) if !words.is_empty() => read.push((page, words)),
            Ok(_) | Err(ocr::Error::Empty) => {}
            Err(ocr::Error::Cancelled) => work.go_on()?,
            Err(ocr::Error::Platform(error)) => return Err(failed(error).into()),
            Err(ocr::Error::Language(tag)) => {
                let mut args = FluentArgs::new();
                args.set("language", tag);
                return Err(failed(tr_args("pdf-ocr-language", &args).to_string()).into());
            }
        }
        // The rest of the file counts when it is done.
        work.did(1);
    }
    Ok((!read.is_empty()).then(|| ocr::searchable_layer(read)))
}

type Note<'a> = dyn Fn(&str, &[(&'static str, FluentValue)]) + 'a;

fn clean(
    session: &mut Session,
    id: DocId,
    file: &File,
    cleaning: Cleaning,
    work: &Work,
    note: &Note,
) -> Made<Bytes> {
    let doc = session.get(id).expect("opened before");
    let pages = scans(doc, &file.used);
    if pages.is_empty() {
        note("tools-note-no-scans", &[]);
        return apply(session, id, Vec::new());
    }
    if cleaning.photos {
        let config = RenderConfig {
            password: file.password.map(Arc::from),
            ..Default::default()
        };
        let mut reader = PageRenderer::new(file.bytes.clone(), config);
        for &page in &pages {
            work.go_on()?;
            // The words of a page that is searchable would be lost.
            let text = reader.filtered_text(page, Default::default());
            if text.is_ok_and(|text| !text.plain_text().trim().is_empty()) {
                continue;
            }
            if let Some(corners) = session.detect_camera_corners(id, page) {
                session.enhance_camera_page_at(id, page, corners, Look::Original, 0)?;
            }
        }
    }
    if cleaning.strength > 0 {
        let settings = ScanCleanSettings::at(cleaning.strength);
        let cleaned = session.scan_clean_job(id, &pages, settings)?;
        let cleaned = cleaned.run(|_, _| !work.cancel.is_cancelled())?;
        let report = session.apply_scan_clean(id, cleaned)?;
        let left: BTreeSet<_> = report.skipped.iter().flat_map(|one| &one.pages).collect();
        if !left.is_empty() {
            note("tools-note-not-cleaned", &[("count", left.len().into())]);
        }
    }
    let bytes = apply(session, id, Vec::new())?;
    if cleaning.straighten
        && let Some((bytes, turned)) = straighten(&bytes, file.password, &pages, work)?
    {
        note("tools-note-straightened", &[("count", turned.into())]);
        return Ok(bytes);
    }
    Ok(bytes)
}

fn export(
    session: &mut Session,
    file: &File,
    format: Format,
    dpi: u16,
    work: &Work,
    note: &Note,
) -> Made<Vec<Output>> {
    let id = session.open(&file.name, None, file.bytes.clone(), file.password)?;
    let doc = session.get(id).expect("opened above");
    if !doc.allows_copying() {
        return Err(EditError::NotPermitted("copying from it").into());
    }
    let source = doc.export_source();
    let output = |name, extension, bytes| Output {
        name,
        extension,
        bytes: Arc::new(bytes),
    };
    let outputs = match format {
        Format::Word | Format::PowerPoint | Format::Text => {
            let text = Exporter::from_source(source).text_of(&file.used);
            let text = text.map_err(io::Error::other)?;
            if text.trim().is_empty() {
                note("tools-note-no-text", &[]);
            }
            let bytes = match format {
                Format::Text => text.into_bytes(),
                _ => {
                    let whole = file.used.iter().copied().eq(0..file.count);
                    let part = match whole {
                        true => id,
                        false => {
                            let pages = session.extract(id, &file.used)?;
                            session.open(&file.name, None, pages, file.password)?
                        }
                    };
                    let made = session.get(part).expect("opened above");
                    let made = made.export_office_checked(match format {
                        Format::Word => OfficeFormat::Docx,
                        _ => OfficeFormat::Pptx,
                    });
                    if !made.truncated_pages.is_empty() {
                        let count = made.truncated_pages.len();
                        note("tools-note-partly", &[("count", count.into())]);
                    }
                    if part != id {
                        session.close(part);
                    }
                    made.bytes
                }
            };
            vec![output(file.stem.clone(), format.extension(), bytes)]
        }
        Format::Png | Format::Jpeg => {
            let kind = match format {
                Format::Png => ImageFormat::Png,
                _ => ImageFormat::Jpeg { quality: 90 },
            };
            let mut outputs = Vec::new();
            let mut exporter = Exporter::from_source(source);
            let drawn = exporter.images(&file.used, f64::from(dpi), kind, |page, bytes| {
                work.go_on().map_err(|error| error.to_string())?;
                work.did(1);
                let name = match file.count {
                    1 => file.stem.clone(),
                    last => numbered(&file.stem, page + 1, last),
                };
                outputs.push(output(name, format.extension(), bytes));
                Ok(())
            });
            drawn.map_err(io::Error::other)?;
            outputs
        }
        Format::Pictures => {
            // Dots and lines are not what one looks for.
            let found = extract_images(&source, &file.used, 16).map_err(io::Error::other)?;
            if !found.skipped.is_empty() {
                let count = found.skipped.len();
                note("tools-note-pictures-left", &[("count", count.into())]);
            }
            if found.images.is_empty() {
                note("tools-note-no-pictures", &[]);
            }
            let last = found.images.len();
            let pictures = found.images.into_iter().enumerate();
            pictures
                .map(|(at, picture)| {
                    let mut args = FluentArgs::new();
                    args.set("name", file.stem.clone());
                    args.set("page", picture.page + 1);
                    let name = tr_args("tools-picture-name", &args);
                    let name = numbered(&name, at + 1, last);
                    output(name, picture.extension, picture.data)
                })
                .collect()
        }
    };
    session.close(id);
    Ok(outputs)
}

/// All that can be removed, but the bookmarks: one sees those, and needs them.
pub(super) fn usually_hidden() -> Vec<String> {
    HIDDEN
        .into_iter()
        .filter(|what| *what != Hidden::Bookmarks)
        .map(|what| what.id().to_owned())
        .collect()
}
