//! What each tool makes of the files in its table: new PDFs, and never a change
//! to the files themselves.

use std::{
    collections::HashMap,
    fmt::Write as _,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use pdfcraft_cos::{SaveOptions, write_full};
use pdfcraft_create::{LETTER, from_text_embedded};
use pdfcraft_engine::{
    BoxSpec, Edit, HeaderFooter, ImagePage, ImageResolution, PageBox, ScaleMode, ScaleOrientation,
    ScaleRequest, SourceKind, guard,
    print::{Subset, select_pages},
    source_kind,
};
use pdfcraft_render::PageInfo;
use zeroize::Zeroizing;

use super::{copies::Cleaning, *};
use crate::{ocr::Cancellation, workspace::dialogs::pages::crop_boxes};

/// The files of open tabs by path: their bytes, and the password they opened with.
pub(in crate::workspace) type OpenFiles =
    HashMap<PathBuf, (Arc<Vec<u8>>, Option<Zeroizing<String>>)>;

pub(super) type Bytes = Arc<Vec<u8>>;
pub(super) type Made<T> = gpui_kit::Result<T>;

/// What a job says while it runs, and how it is stopped.
#[derive(Default)]
pub(super) struct Work {
    pub cancel: Cancellation,
    /// Pages, of all files.
    done: AtomicUsize,
    all: AtomicUsize,
    notes: Mutex<Vec<SharedString>>,
}

impl Work {
    /// An error when somebody stopped it.
    pub fn go_on(&self) -> Made<()> {
        match self.cancel.is_cancelled() {
            true => Err(io::Error::from(io::ErrorKind::Interrupted).into()),
            false => Ok(()),
        }
    }

    pub fn did(&self, pages: usize) {
        self.done.fetch_add(pages, Ordering::Relaxed);
    }

    /// How much of it is done, of a hundred, when that is known.
    pub fn percent(&self) -> Option<usize> {
        let (done, all) = (&self.done, &self.all);
        let (done, all) = (done.load(Ordering::Relaxed), all.load(Ordering::Relaxed));
        (done > 0 && all > 0).then(|| (100 * done / all).min(99))
    }

    /// What one should know of a file, beside that it was made.
    pub fn note(&self, note: SharedString) {
        self.notes.lock().expect("nothing fails with it").push(note);
    }

    pub fn notes(&self) -> Vec<SharedString> {
        std::mem::take(&mut self.notes.lock().expect("nothing fails with it"))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Bookmarks {
    /// One for each file, with its own below it.
    #[default]
    Files,
    /// Those that the files have.
    Kept,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Numbers {
    #[default]
    None,
    Bates,
    Plain,
}

/// Files bound one after another.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Binding {
    /// Each file is an exhibit, by letter or else by number.
    pub exhibits: Option<bool>,
    /// A page at the start with what is where.
    pub index: bool,
    pub covers: bool,
    pub stamp: bool,
    pub bookmarks: Bookmarks,
    pub paper: Option<[f64; 2]>,
    /// The name of its file at the foot of each page.
    pub names: bool,
    /// Each file starts on the front of a sheet.
    pub right_hand: bool,
    pub numbers: Numbers,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Which {
    #[default]
    All,
    Odd,
    Even,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Job {
    Bind(Binding),
    /// The pages of all files, in the order of the new PDF.
    Mix,
    SplitAtCuts,
    SplitEvery(usize),
    SplitBySize(usize),
    /// The chosen pages of all files in one PDF, or a PDF for each.
    Extract {
        each: bool,
    },
    Rotate {
        degrees: i64,
        which: Which,
    },
    Resize {
        size: [f64; 2],
        turns: bool,
        fill: bool,
    },
    Crop([f32; 4]),
    /// Words that one can find and copy, on pages that are pictures.
    Searchable,
    Reduce {
        smallest: bool,
    },
    Export {
        format: Format,
        /// How fine the pictures of pages are.
        dpi: u16,
    },
    Clean(Cleaning),
    Protect(Protection),
    Watermark(Watermark),
    /// One run of numbers over all files.
    Bates {
        format: BatesFormat,
        /// The files are named after their numbers.
        by_number: bool,
    },
    Flatten {
        comments: bool,
        fields: bool,
    },
    Hidden(Vec<Hidden>),
}

/// A file of the table.
#[derive(Clone)]
pub(super) struct Source {
    pub path: PathBuf,
    /// The pages to use as they are written, such as `1-3, 5`.
    pub used: String,
    /// Pages that start a new PDF, from 0.
    pub cuts: Vec<usize>,
}

pub(super) struct Output {
    pub name: String,
    pub extension: &'static str,
    pub bytes: Bytes,
}

/// A PDF that a tool will make, and how many pages it will have, when that is
/// known without making it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Planned {
    pub name: String,
    /// Empty when it is not one file.
    pub extension: &'static str,
    pub pages: Option<usize>,
}

pub(super) struct File<'a> {
    pub stem: String,
    pub name: String,
    pub bytes: Bytes,
    pub password: Option<&'a str>,
    pub count: usize,
    /// From 0, in the order they are written.
    pub used: Vec<usize>,
    cuts: &'a [usize],
}

impl Job {
    /// The pages of a file that this uses, or nothing when `text` does not say pages.
    /// To extract, they have to be chosen.
    pub fn pages(&self, text: &str, count: usize) -> Option<Vec<usize>> {
        if text.trim().is_empty() && matches!(self, Self::Extract { .. }) {
            return Some(Vec::new());
        }
        select_pages(count, Some(text), &[], Subset::All, false).ok()
    }
}

/// The pages of a new PDF in their order: the place of the file, and its page.
pub(super) type Order = [(usize, usize)];

/// The pages one after another, or in turn when the files are mixed.
pub(super) fn deal(used: &[Vec<usize>], mix: Option<(bool, usize)>) -> Vec<(usize, usize)> {
    let Some((backwards, run)) = mix else {
        let files = used.iter().enumerate();
        return files
            .flat_map(|(file, pages)| pages.iter().map(move |&page| (file, page)))
            .collect();
    };
    let pages: Vec<Vec<usize>> = used
        .iter()
        .enumerate()
        .map(|(file, pages)| match backwards && file == 1 {
            true => pages.iter().rev().copied().collect(),
            false => pages.clone(),
        })
        .collect();
    let mut runs: Vec<_> = pages.iter().map(|pages| pages.chunks(run.max(1))).collect();
    let mut order = Vec::new();
    loop {
        let before = order.len();
        for (file, runs) in runs.iter_mut().enumerate() {
            order.extend(runs.next().into_iter().flatten().map(|&page| (file, page)));
        }
        if order.len() == before {
            return order;
        }
    }
}

/// Pages of a file that follow each other in the new PDF.
struct Run {
    file: usize,
    pages: Vec<usize>,
    /// The first of its file.
    starts_file: bool,
}

fn runs(order: &Order) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for &(file, page) in order {
        match runs.last_mut() {
            Some(run) if run.file == file => run.pages.push(page),
            _ => {
                let starts_file = runs.iter().all(|run| run.file != file);
                runs.push(Run {
                    file,
                    pages: vec![page],
                    starts_file,
                });
            }
        }
    }
    runs
}

/// `1-3, 5` for the pages 0, 1, 2 and 4, and `3-1` for 2, 1 and 0.
pub(super) fn written_pages(pages: &[usize]) -> String {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &page in pages {
        match runs.last_mut() {
            Some((first, last))
                if (*first <= *last && *last + 1 == page)
                    || (*first >= *last && page + 1 == *last) =>
            {
                *last = page;
            }
            _ => runs.push((page, page)),
        }
    }
    let run = |(first, last)| match first == last {
        true => format!("{}", first + 1),
        false => format!("{}-{}", first + 1, last + 1),
    };
    runs.into_iter().map(run).collect::<Vec<_>>().join(", ")
}

pub(super) fn stem(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or(path.as_os_str());
    stem.to_string_lossy().into_owned()
}

/// `A`, `B` … `Z`, `AA`, or else `1`, `2`.
pub(super) fn exhibit_code(mut index: usize, lettered: bool) -> String {
    if !lettered {
        return (index + 1).to_string();
    }
    let mut letters = Vec::new();
    loop {
        letters.push(char::from(b'A' + (index % 26) as u8));
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    letters.into_iter().rev().collect()
}

fn exhibit_title(index: usize, lettered: bool) -> SharedString {
    let mut args = FluentArgs::new();
    args.set("code", exhibit_code(index, lettered));
    tr_args("pdf-bundle-exhibit", &args)
}

pub(super) fn named(key: &str, name: &str) -> String {
    let mut args = FluentArgs::new();
    args.set("name", name);
    tr_args(key, &args).to_string()
}

pub(super) fn copy_name(job: &Job, stem: &str) -> String {
    let label = match job {
        Job::Rotate { .. } => "tools-rotated-name",
        Job::Resize { .. } => "tools-resized-name",
        Job::Crop(_) => "tools-cropped-name",
        Job::Searchable => "tools-searchable-name",
        Job::Reduce { .. } => "tools-reduced-name",
        Job::Clean(_) => "tools-cleaned-name",
        Job::Protect(_) => "tools-protected-name",
        Job::Watermark(_) => "tools-watermarked-name",
        Job::Bates { .. } => "tools-numbered-name",
        Job::Flatten { .. } => "tools-flattened-name",
        Job::Hidden(_) => "tools-hidden-name",
        Job::Export { .. } => return stem.to_owned(),
        _ => "tools-extracted-name",
    };
    named(label, stem)
}

fn part_name(stem: &str, pages: &[usize]) -> String {
    let ends = [pages.first(), pages.last()].map(|page| page.map_or(0, |page| page + 1));
    match ends {
        [first, last] if first == last => format!("{stem} {first}"),
        [first, last] => format!("{stem} {first}-{last}"),
    }
}

/// The pages of each PDF that a file is split into.
fn parts(used: &[usize], cuts: &[usize], every: Option<usize>) -> Vec<Vec<usize>> {
    if let Some(every) = every {
        return used.chunks(every.max(1)).map(<[_]>::to_vec).collect();
    }
    let mut parts: Vec<Vec<usize>> = Vec::new();
    for &page in used {
        // The page of a cut may be left out: the next one starts the new PDF.
        let starts = |last: usize| {
            cuts.iter()
                .any(|&cut| cut == page || (last < cut && cut <= page))
        };
        match parts.last_mut() {
            Some(part) if !starts(*part.last().expect("a part has pages")) => part.push(page),
            _ => parts.push(vec![page]),
        }
    }
    parts
}

/// Where everything is in a bound PDF.
struct Layout {
    /// The first page of each run, or its cover.
    starts: Vec<usize>,
    /// Empty pages, by their place in the finished PDF.
    blanks: Vec<usize>,
    count: usize,
}

fn layout(binding: &Binding, runs: &[Run], index_pages: usize) -> Layout {
    let (mut starts, mut blanks, mut page) = (Vec::new(), Vec::new(), index_pages);
    for run in runs {
        if binding.right_hand && run.starts_file && page % 2 == 1 {
            blanks.push(page);
            page += 1;
        }
        starts.push(page);
        page += run.pages.len() + usize::from(binding.covers);
    }
    Layout {
        starts,
        blanks,
        count: page,
    }
}

/// An index of more files may need a second page.
const FILES_ON_AN_INDEX_PAGE: usize = 12;

/// What a job makes. `files` has the name, the pages used, all pages and the cuts of each,
/// and `order` the pages of the one PDF, when it makes one.
pub(super) fn plan(
    job: &Job,
    name: &str,
    files: &[(String, Vec<usize>, usize, Vec<usize>)],
    order: &Order,
) -> Vec<Planned> {
    if files.is_empty() {
        return Vec::new();
    }
    let one = |pages| {
        vec![Planned {
            name: name.to_owned(),
            extension: "pdf",
            pages,
        }]
    };
    match job {
        Job::Bind(binding) => {
            let runs = runs(order);
            let indexed = runs.iter().filter(|run| run.starts_file).count();
            one((!binding.index || indexed <= FILES_ON_AN_INDEX_PAGE)
                .then(|| layout(binding, &runs, usize::from(binding.index)).count))
        }
        Job::Mix | Job::Extract { each: false } => one(Some(order.len())),
        Job::SplitBySize(_) => files
            .iter()
            .map(|(stem, ..)| Planned {
                name: named("tools-size-parts", stem),
                extension: "",
                pages: None,
            })
            .collect(),
        Job::SplitAtCuts | Job::SplitEvery(_) => files
            .iter()
            .flat_map(|(stem, used, _, cuts)| {
                let parts = parts(used, cuts, every(job));
                parts.into_iter().map(move |pages| Planned {
                    name: part_name(stem, &pages),
                    extension: "pdf",
                    pages: Some(pages.len()),
                })
            })
            .collect(),
        Job::Extract { each: true } => files
            .iter()
            .filter(|(_, used, ..)| !used.is_empty())
            .map(|(stem, used, ..)| Planned {
                name: copy_name(job, stem),
                extension: "pdf",
                pages: Some(used.len()),
            })
            .collect(),
        Job::Export { format, .. } => files
            .iter()
            .map(|(stem, used, ..)| Planned {
                name: match format {
                    Format::Pictures => named("tools-pictures-of", stem),
                    Format::Png | Format::Jpeg if used.len() > 1 => part_name(stem, used),
                    _ => stem.clone(),
                },
                extension: format.extension(),
                pages: (*format != Format::Pictures).then_some(used.len()),
            })
            .collect(),
        Job::Bates { format, by_number } if *by_number => {
            let counts: Vec<_> = files.iter().map(|(_, _, count, _)| *count).collect();
            let spans = format.spans(&counts).unwrap_or_default();
            let copies = spans.into_iter().zip(counts);
            copies
                .map(|(span, count)| Planned {
                    name: copies::span_name(format, span),
                    extension: "pdf",
                    pages: Some(count),
                })
                .collect()
        }
        _ => files
            .iter()
            .map(|(stem, _, count, _)| Planned {
                name: copy_name(job, stem),
                extension: "pdf",
                pages: Some(*count),
            })
            .collect(),
    }
}

fn every(job: &Job) -> Option<usize> {
    match job {
        Job::SplitEvery(pages) => Some(*pages),
        _ => None,
    }
}

/// A file as a PDF, from its tab or else from the disk.
pub(super) fn pdf_of(session: &Session, path: &Path, open: &OpenFiles) -> Made<Bytes> {
    if let Some((bytes, _)) = open.get(path) {
        return Ok(bytes.clone());
    }
    let name = file_name(path);
    let bytes =
        fs::read(path).map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
    match source_kind(&name, &bytes) {
        Some(SourceKind::Pdf) => Ok(Arc::new(bytes)),
        Some(SourceKind::Image) => Ok(session.create_from_images_with(
            &[(name, bytes)],
            ImageResolution::Embedded,
            ImagePage::fixed(LETTER, true),
        )?),
        _ => Err(file_error(&name, key("pdf-bundle-invalid-source")).into()),
    }
}

/// A file as a PDF of its own.
pub(in crate::workspace) fn as_pdf(path: &Path, open: &OpenFiles) -> Made<Bytes> {
    guard(|| pdf_of(&Session::new(), path, open)).map_err(io::Error::other)?
}

fn file_error(name: &str, key: &'static str) -> io::Error {
    io::Error::other(named(key, name))
}

/// The PDFs of a job. `name` and `order` are for the one it makes, when it is one.
pub(super) fn make(
    job: &Job,
    sources: &[Source],
    open: &OpenFiles,
    name: &str,
    order: &Order,
    work: &Work,
) -> Made<Vec<Output>> {
    guard(|| {
        let mut session = Session::new();
        session.set_javascript(false);
        let files = sources
            .iter()
            .map(|source| read(&mut session, job, source, open))
            .collect::<Made<Vec<_>>>()?;
        if let Some((file, _)) = order
            .iter()
            .find(|(file, page)| files[*file].count <= *page)
        {
            return Err(file_error(&files[*file].name, key("tools-invalid-pages")).into());
        }
        let pages = files.iter().map(|file| file.count).sum();
        work.all.store(pages, Ordering::Relaxed);
        let made = run(&mut session, job, &files, name, order, work)?;
        work.go_on()?;
        Ok(made)
    })
    .map_err(io::Error::other)?
}

fn read<'a>(
    session: &mut Session,
    job: &Job,
    source: &'a Source,
    open: &'a OpenFiles,
) -> Made<File<'a>> {
    let name = file_name(&source.path);
    let bytes = pdf_of(session, &source.path, open)?;
    let password = open
        .get(&source.path)
        .and_then(|(_, password)| password.as_ref())
        .map(|password| password.as_str());
    let count = if password.is_some() {
        let id = session.open(&name, None, bytes.clone(), password)?;
        let count = session.get(id).map_or(0, |doc| doc.info.pages.len());
        session.close(id);
        count
    } else {
        session.page_count_of(&name, &bytes)?
    };
    if count == 0 {
        return Err(file_error(&name, key("pdf-bundle-empty-source")).into());
    }
    let used = job
        .pages(&source.used, count)
        .ok_or_else(|| file_error(&name, key("tools-invalid-pages")))?;
    Ok(File {
        stem: stem(&source.path),
        name,
        bytes,
        password,
        count,
        used,
        cuts: &source.cuts,
    })
}

fn run(
    session: &mut Session,
    job: &Job,
    files: &[File],
    name: &str,
    order: &Order,
    work: &Work,
) -> Made<Vec<Output>> {
    let one = |bytes| {
        vec![Output {
            name: name.to_owned(),
            extension: "pdf",
            bytes,
        }]
    };
    Ok(match job {
        Job::Bind(binding) => one(bind(session, binding, files, &runs(order))?),
        Job::Mix | Job::Extract { each: false } => {
            let runs = runs(order);
            one(match &runs[..] {
                [run] => {
                    let file = &files[run.file];
                    session.extract_from_bytes(
                        &file.name,
                        &file.bytes,
                        file.password,
                        &run.pages,
                    )?
                }
                _ => {
                    let parts: Vec<_> = runs.iter().map(|run| part(files, run)).collect();
                    let groups: Vec<_> = runs.iter().map(|run| run.file as u64).collect();
                    let passwords: Vec<_> =
                        runs.iter().map(|run| files[run.file].password).collect();
                    session.combine_grouped(&parts, &groups, &passwords)?
                }
            })
        }
        Job::Extract { each: true } => files
            .iter()
            .filter(|file| !file.used.is_empty())
            .map(|file| {
                let bytes = session.extract_from_bytes(
                    &file.name,
                    &file.bytes,
                    file.password,
                    &file.used,
                )?;
                Ok(Output {
                    name: copy_name(job, &file.stem),
                    extension: "pdf",
                    bytes,
                })
            })
            .collect::<Made<_>>()?,
        Job::SplitAtCuts | Job::SplitEvery(_) | Job::SplitBySize(_) => {
            let mut made = Vec::new();
            for file in files {
                split(session, job, file, &mut made)?;
            }
            made
        }
        Job::Rotate { .. } | Job::Resize { .. } | Job::Crop(_) => files
            .iter()
            .map(|file| change(session, job, file))
            .collect::<Made<_>>()?,
        _ => {
            let spans = match job {
                Job::Bates { format, .. } => {
                    let counts: Vec<_> = files.iter().map(|file| file.count).collect();
                    format.spans(&counts)?
                }
                _ => Vec::new(),
            };
            let (mut made, mut before) = (Vec::new(), 0);
            for (index, file) in files.iter().enumerate() {
                work.go_on()?;
                let numbers = spans.get(index).copied();
                let copies = copies::copy(session, job, file, numbers, work);
                // Which one it was, of many.
                let copies =
                    copies.map_err(|error| io::Error::other(format!("{}: {error}", file.name)))?;
                made.extend(copies);
                before += file.count;
                work.done.store(before, Ordering::Relaxed);
            }
            made
        }
    })
}

type Part = (String, Bytes, Option<String>);

/// The pages of a run, for the engine to combine.
fn part(files: &[File], run: &Run) -> Part {
    let file = &files[run.file];
    let all = run.pages.iter().copied().eq(0..file.count);
    (
        file.stem.clone(),
        file.bytes.clone(),
        (!all).then(|| written_pages(&run.pages)),
    )
}

fn split(session: &mut Session, job: &Job, file: &File, made: &mut Vec<Output>) -> Made<()> {
    let output = |pages: &[usize], bytes| Output {
        name: part_name(&file.stem, pages),
        extension: "pdf",
        bytes,
    };
    if let Job::SplitBySize(most) = job {
        let bytes = match file.used.iter().copied().eq(0..file.count) {
            true => file.bytes.clone(),
            false => {
                session.extract_from_bytes(&file.name, &file.bytes, file.password, &file.used)?
            }
        };
        let id = session.open(&file.name, None, bytes, file.password)?;
        let parts = session.split_by_size(id, *most)?;
        session.close(id);
        made.extend(
            parts
                .into_iter()
                .map(|(first, last, bytes)| output(&file.used[first - 1..last], bytes)),
        );
        return Ok(());
    }
    let id = session.open(&file.name, None, file.bytes.clone(), file.password)?;
    for pages in parts(&file.used, file.cuts, every(job)) {
        made.push(output(&pages, session.extract(id, &pages)?));
    }
    session.close(id);
    Ok(())
}

fn change(session: &mut Session, job: &Job, file: &File) -> Made<Output> {
    let id = session.open(&file.name, None, file.bytes.clone(), file.password)?;
    let info = &session.get(id).expect("opened above").info.pages;
    let edits = match job {
        Job::Rotate { degrees, which } => {
            let pages: Vec<_> = (file.used.iter().copied())
                .filter(|page| match which {
                    Which::All => true,
                    Which::Odd => page % 2 == 0,
                    Which::Even => page % 2 == 1,
                })
                .collect();
            // A file of one page has no even ones: its copy is as it was.
            (!pages.is_empty())
                .then_some(Edit::RotatePages {
                    pages,
                    degrees: *degrees,
                })
                .into_iter()
                .collect()
        }
        Job::Resize { size, turns, fill } => {
            vec![scale(file.used.clone(), *size, *turns, *fill)]
        }
        Job::Crop(margins) => crop_boxes(info, &file.used, *margins)
            .map_err(|page| {
                let mut args = FluentArgs::new();
                args.set("page", page + 1);
                io::Error::other(format!(
                    "{}: {}",
                    file.name,
                    tr_args("crop-too-much", &args)
                ))
            })?
            .into_iter()
            .map(|(pages, area)| Edit::SetPageBox {
                pages,
                which: PageBox::Crop,
                spec: BoxSpec::Rect(area),
            })
            .collect(),
        _ => unreachable!("only for what changes pages"),
    };
    let bytes = apply(session, id, edits)?;
    session.close(id);
    Ok(Output {
        name: copy_name(job, &file.stem),
        extension: "pdf",
        bytes,
    })
}

pub(super) fn apply(session: &mut Session, id: DocId, edits: Vec<Edit>) -> Made<Bytes> {
    if !edits.is_empty() {
        session.apply(
            id,
            Edit::Batch {
                label: String::new(),
                edits,
            },
        )?;
    }
    let bytes = session.save_full_bytes(id)?;
    session.check_save(id, &bytes)?;
    Ok(bytes)
}

fn scale(pages: Vec<usize>, [width, height]: [f64; 2], turns: bool, fill: bool) -> Edit {
    Edit::ScalePages {
        pages,
        request: ScaleRequest {
            width,
            height,
            mode: match fill {
                true => ScaleMode::Fill,
                false => ScaleMode::Fit,
            },
            orientation: match turns {
                true => ScaleOrientation::Match,
                false => ScaleOrientation::Exact,
            },
            shared: Default::default(),
        },
    }
}

fn text_page(title: &str, text: &str, paper: (f64, f64), size: f64) -> Made<Bytes> {
    let note = tr("pdf-bundle-index-escaped-text");
    let page = from_text_embedded(title, text, paper, size, &note)?;
    Ok(Arc::new(write_full(&page, &SaveOptions::default())?))
}

/// The page of what is where, with the places in the finished PDF whatever the
/// labels of the pages.
fn make_index(
    binding: &Binding,
    files: &[File],
    runs: &[Run],
    starts: &[usize],
    paper: (f64, f64),
) -> Made<Bytes> {
    let title = index_title(binding);
    let mut text = format!("{title}\n\n");
    let first = runs.iter().zip(starts).filter(|(run, _)| run.starts_file);
    for (index, (run, start)) in first.enumerate() {
        let name = files[run.file].name.replace(char::is_control, " ");
        let mut args = FluentArgs::new();
        args.set("page", start + 1);
        let _ = match binding.exhibits {
            Some(lettered) => {
                args.set("exhibit", exhibit_title(index, lettered).to_string());
                let entry = tr_args("pdf-bundle-index-entry", &args);
                writeln!(text, "{entry}\n{name}\n")
            }
            None => writeln!(text, "{name}\n{}\n", tr_args("tools-contents-page", &args)),
        };
    }
    text_page(&title, &text, paper, 11.)
}

fn index_title(binding: &Binding) -> SharedString {
    tr(match binding.exhibits {
        Some(_) => "pdf-bundle-index",
        None => "tools-contents",
    })
}

/// The pages we add are as large as the first one of the files, when one can
/// write on it.
fn front_paper(session: &mut Session, binding: &Binding, files: &[File]) -> Made<(f64, f64)> {
    if let Some([width, height]) = binding.paper {
        return Ok((width, height));
    }
    let Some((file, page)) = files
        .first()
        .and_then(|file| Some((file, *file.used.first()?)))
    else {
        return Ok(LETTER);
    };
    let id = session.open(&file.name, None, file.bytes.clone(), file.password)?;
    let size = session.get(id).and_then(|doc| {
        let page = doc.info.pages.get(page)?;
        Some((f64::from(page.width), f64::from(page.height)))
    });
    session.close(id);
    Ok(size
        .filter(|(width, height)| {
            (400. ..=900.).contains(width) && (550. ..=1300.).contains(height)
        })
        .unwrap_or(LETTER))
}

fn mismatch() -> io::Error {
    io::Error::other(tr("pdf-bundle-page-mismatch").to_string())
}

fn bind(session: &mut Session, binding: &Binding, files: &[File], runs: &[Run]) -> Made<Bytes> {
    let titles: Vec<String> = runs
        .iter()
        .enumerate()
        .map(|(index, run)| match binding.exhibits {
            Some(lettered) => exhibit_title(index, lettered).to_string(),
            None => files[run.file].stem.clone(),
        })
        .collect();
    let paper = front_paper(session, binding, files)?;
    let mut place = layout(binding, runs, usize::from(binding.index));
    let mut parts: Vec<Part> = Vec::new();
    let mut passwords = Vec::new();
    // The pages of a file are of one group, and any page of ours is one of its own.
    let mut groups = Vec::new();
    let mut own = (files.len() as u64)..;
    if binding.index {
        let title = index_title(binding);
        let mut index = make_index(binding, files, runs, &place.starts, paper)?;
        let pages = session.page_count_of(&title, &index)?;
        // The line of a page number always fits, so a longer number cannot
        // change how many pages there are.
        if pages != 1 {
            place = layout(binding, runs, pages);
            index = make_index(binding, files, runs, &place.starts, paper)?;
        }
        parts.push((title.to_string(), index, None));
        passwords.push(None);
        groups.extend(own.next());
    }
    for (run, title) in runs.iter().zip(&titles) {
        if binding.covers {
            parts.push((title.clone(), text_page(title, title, paper, 36.)?, None));
            passwords.push(None);
            groups.extend(own.next());
        }
        let mut part = part(files, run);
        if !binding.covers {
            part.0.clone_from(title);
        }
        parts.push(part);
        passwords.push(files[run.file].password);
        groups.push(run.file as u64);
    }
    let combined = session.combine_grouped(&parts, &groups, &passwords)?;
    let id = session.open("", None, combined, None)?;

    if let Some(size) = binding.paper {
        let count = pages(session, id).len();
        session.apply(id, scale((0..count).collect(), size, true, false))?;
    }
    for &at in &place.blanks {
        let before = &pages(session, id)[at - 1];
        let (width, height) = (f64::from(before.width), f64::from(before.height));
        session.apply(id, Edit::InsertBlankPage { at, width, height })?;
    }
    if pages(session, id).len() != place.count {
        return Err(mismatch().into());
    }
    let mut edits = marks(binding, files, runs, &titles, &place, pages(session, id))?;
    let bound = runs.iter().filter(|run| run.starts_file).count();
    edits.extend(bookmarks(session, id, binding, bound));
    apply(session, id, edits)
}

fn pages(session: &Session, id: DocId) -> &[PageInfo] {
    session.get(id).map_or(&[], |doc| &doc.info.pages)
}

/// Stamps, names and numbers on the pages.
fn marks(
    binding: &Binding,
    files: &[File],
    runs: &[Run],
    titles: &[String],
    place: &Layout,
    pages: &[PageInfo],
) -> Made<Vec<Edit>> {
    let mut edits = Vec::new();
    let mark = |pages, settings| Edit::AddHeaderFooter {
        pages,
        settings,
        replace: false,
    };
    for ((run, title), start) in runs.iter().zip(titles).zip(&place.starts) {
        let first = start + usize::from(binding.covers);
        if binding.stamp {
            let info = pages.get(first).ok_or_else(mismatch)?;
            let (width, height) = (f64::from(info.width), f64::from(info.height));
            let mut stamp = HeaderFooter {
                font_size: 12.0_f64
                    .min(width / title.chars().count() as f64)
                    .min(height / 8.0),
                margins: [18.0_f64.min(height / 8.0), 0.0, 0.0, 0.0],
                ..HeaderFooter::default()
            };
            stamp.text[1] = title.clone();
            edits.push(mark(vec![first], stamp));
        }
        if binding.names {
            let mut foot = footer();
            foot.text[3] = files[run.file].stem.replace(char::is_control, " ");
            edits.push(mark((first..first + run.pages.len()).collect(), foot));
        }
    }
    let number = match binding.numbers {
        Numbers::None => return Ok(edits),
        Numbers::Bates => "<<Bates Number#6#1##>>",
        Numbers::Plain => "<<1>>",
    };
    let mut foot = footer();
    foot.text[5] = number.into();
    edits.push(mark((0..pages.len()).collect(), foot));
    Ok(edits)
}

fn footer() -> HeaderFooter {
    HeaderFooter {
        font_size: 9.,
        ..HeaderFooter::default()
    }
}

/// The engine gives each part a bookmark, with those of the file below it.
fn bookmarks(session: &Session, id: DocId, binding: &Binding, files: usize) -> Vec<Edit> {
    let index = usize::from(binding.index);
    let mut edits = Vec::new();
    match binding.bookmarks {
        // A cover and its file become one, the file below its cover.
        Bookmarks::Files if binding.covers => {
            for file in (0..files).rev() {
                let cover = index + 2 * file;
                edits.push(Edit::MoveBookmark {
                    from: vec![cover + 1],
                    to_parent: vec![cover],
                    index: 0,
                });
            }
        }
        Bookmarks::Files => {}
        Bookmarks::Kept => {
            let rows = session.bookmark_page(id, 0, usize::MAX);
            let rows = rows.map(|page| page.rows).unwrap_or_default();
            for file in (index..index + files).rev() {
                let own = rows
                    .iter()
                    .filter(|row| row.path.len() == 2 && row.path[0] == file)
                    .count();
                edits.extend((0..own).map(|place| Edit::MoveBookmark {
                    from: vec![file, 0],
                    to_parent: Vec::new(),
                    index: file + 1 + place,
                }));
                edits.push(Edit::DeleteBookmark { path: vec![file] });
            }
        }
        Bookmarks::None => {
            let all = index + files * (1 + usize::from(binding.covers));
            edits.extend(
                (0..all)
                    .rev()
                    .map(|place| Edit::DeleteBookmark { path: vec![place] }),
            );
        }
    }
    edits
}
