//! The tools that make new PDFs of one or many files. They have a tab of their
//! own, with the files in the middle and how to do it at the right.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    time::{Duration, SystemTime},
};

use gpui_kit::component::input::{InputEvent, InputState};
use pdfcraft_engine::{BatesFormat, Edit, Hidden, Printing, Protection, Watermark};
use serde::{Deserialize, Serialize};
use shell::PageScrollbar;

use crate::settings::Settings;

use super::{
    diagnostics::Diagnostic,
    dialogs::pages::{PAPERS, length, written},
    editing::publish_output,
    window::PdfFiles,
    *,
};
use shell::explorer::FileFilter;

mod copies;
mod make;
mod options;
mod pages;
mod saved;
mod straighten;
mod table;

#[cfg(test)]
mod tests;

use copies::{Cleaning, Format};
use make::{Binding, Bookmarks, Job, Numbers, Output, Planned, Source, Which, Work};
pub(super) use make::{OpenFiles, as_pdf};
use pages::Preview;
pub(crate) use saved::SavedTool;

actions!(
    pdf,
    [
        NewTab,
        CombineFiles,
        CreateBundle,
        MixPages,
        SplitFiles,
        ExtractPages,
        RotateFiles,
        ResizeFiles,
        CropFiles,
        ExportFiles,
        SearchableFiles,
        ReduceFiles,
        CleanScans,
        WatermarkFiles,
        NumberFiles,
        FlattenFiles,
        StripFiles,
        ProtectFiles
    ]
);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Kind {
    #[default]
    Combine,
    Bundle,
    Mix,
    Split,
    Extract,
    Rotate,
    Resize,
    Crop,
    Export,
    Searchable,
    Reduce,
    Clean,
    Watermark,
    Bates,
    Flatten,
    Hidden,
    Protect,
}

impl Kind {
    pub(super) const ALL: [Self; 17] = [
        Self::Combine,
        Self::Bundle,
        Self::Mix,
        Self::Split,
        Self::Extract,
        Self::Rotate,
        Self::Resize,
        Self::Crop,
        Self::Export,
        Self::Searchable,
        Self::Reduce,
        Self::Clean,
        Self::Watermark,
        Self::Bates,
        Self::Flatten,
        Self::Hidden,
        Self::Protect,
    ];

    /// Those that one needs most, for the start page.
    pub(super) const FIRST: [Self; 8] = [
        Self::Combine,
        Self::Bundle,
        Self::Mix,
        Self::Split,
        Self::Extract,
        Self::Export,
        Self::Searchable,
        Self::Reduce,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Combine => key("tools-combine"),
            Self::Bundle => key("tools-bundle"),
            Self::Mix => key("tools-mix"),
            Self::Split => key("tools-split"),
            Self::Extract => key("tools-extract"),
            Self::Rotate => key("tools-rotate"),
            Self::Resize => key("tools-resize"),
            Self::Crop => key("tools-crop"),
            Self::Export => key("tools-export"),
            Self::Searchable => key("tools-searchable"),
            Self::Reduce => key("tools-reduce"),
            Self::Clean => key("tools-clean"),
            Self::Watermark => key("tools-watermark"),
            Self::Bates => key("tools-bates"),
            Self::Flatten => key("tools-flatten"),
            Self::Hidden => key("tools-hidden"),
            Self::Protect => key("tools-protect"),
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::Combine => key("tools-combine-about"),
            Self::Bundle => key("tools-bundle-about"),
            Self::Mix => key("tools-mix-about"),
            Self::Split => key("tools-split-about"),
            Self::Extract => key("tools-extract-about"),
            Self::Rotate => key("tools-rotate-about"),
            Self::Resize => key("tools-resize-about"),
            Self::Crop => key("tools-crop-about"),
            Self::Export => key("tools-export-about"),
            Self::Searchable => key("tools-searchable-about"),
            Self::Reduce => key("tools-reduce-about"),
            Self::Clean => key("tools-clean-about"),
            Self::Watermark => key("tools-watermark-about"),
            Self::Bates => key("tools-bates-about"),
            Self::Flatten => key("tools-flatten-about"),
            Self::Hidden => key("tools-hidden-about"),
            Self::Protect => key("tools-protect-about"),
        }
    }

    pub(super) fn sign(self, p: Palette) -> CommandIcon {
        use CommandFamily::{Blue, Green, Orange, Red};
        let (glyph, family) = match self {
            Self::Combine => (regular::DOCUMENT_MULTIPLE, Green),
            Self::Bundle => (regular::BOOK_OPEN, Green),
            Self::Mix => (regular::ARROW_SWAP, Green),
            Self::Split => (regular::DOCUMENT_PAGE_BREAK, Blue),
            Self::Extract => (regular::ARROW_EXPORT, Blue),
            Self::Rotate => (regular::ROTATE_RIGHT, Orange),
            Self::Resize => (regular::EXPAND, Orange),
            Self::Crop => (regular::CROP, Orange),
            Self::Clean => (regular::PAINT_BRUSH, Orange),
            Self::Export => (regular::DOCUMENT_WORD, Blue),
            Self::Searchable => (regular::SEARCH, Blue),
            Self::Reduce => (regular::SHRINK, Blue),
            Self::Watermark => (regular::STAMP, Red),
            Self::Bates => (regular::NUMBER_SYMBOL, Red),
            Self::Flatten => (regular::FLATTEN, Red),
            Self::Hidden => (regular::EYE_OFF, Red),
            Self::Protect => (regular::LOCK_CLOSED, Red),
        };
        CommandIcon::new(glyph, family, p)
    }

    pub(super) fn action(self) -> Box<dyn Action> {
        match self {
            Self::Combine => Box::new(CombineFiles),
            Self::Bundle => Box::new(CreateBundle),
            Self::Mix => Box::new(MixPages),
            Self::Split => Box::new(SplitFiles),
            Self::Extract => Box::new(ExtractPages),
            Self::Rotate => Box::new(RotateFiles),
            Self::Resize => Box::new(ResizeFiles),
            Self::Crop => Box::new(CropFiles),
            Self::Export => Box::new(ExportFiles),
            Self::Searchable => Box::new(SearchableFiles),
            Self::Reduce => Box::new(ReduceFiles),
            Self::Clean => Box::new(CleanScans),
            Self::Watermark => Box::new(WatermarkFiles),
            Self::Bates => Box::new(NumberFiles),
            Self::Flatten => Box::new(FlattenFiles),
            Self::Hidden => Box::new(StripFiles),
            Self::Protect => Box::new(ProtectFiles),
        }
    }

    /// The name of what it makes, when that is one PDF.
    fn file_name(self) -> SharedString {
        tr(match self {
            Self::Bundle => "tools-bundle-name",
            Self::Mix => "tools-mix-name",
            Self::Extract => "tools-extract-name",
            _ => "tools-combine-name",
        })
    }

    /// What an empty field of pages means.
    fn empty_pages(self) -> SharedString {
        tr(match self {
            Self::Extract => "tools-none",
            _ => "tools-all",
        })
    }

    /// It works on the pages one writes, and else on whole files.
    fn by_page(self) -> bool {
        !matches!(
            self,
            Self::Reduce | Self::Protect | Self::Bates | Self::Flatten | Self::Hidden
        )
    }

    /// Its copies have all pages, the chosen ones changed.
    fn changes_pages(self) -> bool {
        use Kind::{Clean, Crop, Resize, Rotate, Searchable, Watermark};
        matches!(
            self,
            Rotate | Resize | Crop | Clean | Searchable | Watermark
        )
    }

    /// One chooses pages for it by looking at them.
    fn starts_with_pages(self) -> bool {
        matches!(self, Self::Mix | Self::Split | Self::Extract)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum SplitBy {
    #[default]
    Cuts,
    Count,
    Size,
}

/// What is chosen at the right, for every tool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Options {
    bookmarks: Bookmarks,
    /// One of `PAPERS`, to combine.
    paper: Option<usize>,
    contents: bool,
    names: bool,
    right_hand: bool,
    lettered: bool,
    index: bool,
    stamp: bool,
    covers: bool,
    numbers: Numbers,
    backwards: bool,
    by: SplitBy,
    own_folder: bool,
    each: bool,
    degrees: i64,
    which: Which,
    /// One of `PAPERS`, or the size in the fields.
    size: Option<usize>,
    fill: bool,
    format: Format,
    dpi: u16,
    smallest: bool,
    /// How white the paper of a scan gets.
    strength: u8,
    straighten: bool,
    photos: bool,
    diagonal: bool,
    /// Of a watermark, of a hundred.
    strong: u8,
    behind: bool,
    /// Where a number goes, as `BatesFormat` counts.
    position: usize,
    by_number: bool,
    comments: bool,
    fields: bool,
    /// What to remove, by the names of the engine.
    hidden: Vec<String>,
    printing: bool,
    copying: bool,
    /// Whether to open what it makes, when somebody has said.
    open: Option<bool>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            bookmarks: Bookmarks::Files,
            paper: None,
            contents: false,
            names: false,
            right_hand: false,
            lettered: true,
            index: true,
            stamp: true,
            covers: false,
            numbers: Numbers::Bates,
            backwards: true,
            by: SplitBy::Cuts,
            own_folder: true,
            each: false,
            degrees: 90,
            which: Which::All,
            size: Some(0),
            fill: false,
            format: Format::Word,
            dpi: 150,
            smallest: false,
            strength: 50,
            straighten: true,
            photos: false,
            diagonal: true,
            strong: 50,
            behind: false,
            position: 5,
            by_number: false,
            comments: true,
            fields: true,
            hidden: copies::usually_hidden(),
            printing: true,
            copying: false,
            open: None,
        }
    }
}

struct Fields {
    name: Entity<InputState>,
    run: Entity<InputState>,
    count: Entity<InputState>,
    megabytes: Entity<InputState>,
    width: Entity<InputState>,
    height: Entity<InputState>,
    /// Left, top, right and bottom.
    margins: [Entity<InputState>; 4],
    watermark: Entity<InputState>,
    prefix: Entity<InputState>,
    start: Entity<InputState>,
    digits: Entity<InputState>,
    /// To open the file, and to change it.
    passwords: [Entity<InputState>; 2],
    /// The name for the settings one saves.
    saved: Entity<InputState>,
    _changes: Vec<Subscription>,
}

/// What a file was when it was read, to see whether it is still that.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Seen {
    Tab(DocId, u64),
    Disk(Option<SystemTime>, u64),
}

/// The pages of a file, as they are shown, and those with a bookmark.
struct Look {
    pages: Vec<[f32; 2]>,
    marks: BTreeSet<usize>,
}

struct Trouble {
    message: SharedString,
    /// Its password is asked for where it is read.
    locked: bool,
}

enum State {
    Reading,
    Ready(Look),
    Failed(Trouble),
}

/// A file of the table.
struct Row {
    key: usize,
    path: PathBuf,
    size: u64,
    changed: Option<SystemTime>,
    seen: Seen,
    state: State,
    used: Entity<InputState>,
    /// Where one wants a new PDF to start, when that is not at the bookmarks.
    cuts: Option<BTreeSet<usize>>,
    preview: Preview,
    /// Its pages are in the new PDF already, or were left out of it.
    has_joined: bool,
    _change: Subscription,
}

impl Row {
    fn look(&self) -> Option<&Look> {
        match &self.state {
            State::Ready(look) => Some(look),
            _ => None,
        }
    }

    fn count(&self) -> usize {
        self.look().map_or(0, |look| look.pages.len())
    }

    fn cuts(&self) -> Vec<usize> {
        let marks = self.look().map(|look| &look.marks);
        let cuts = self.cuts.as_ref().or(marks);
        cuts.into_iter().flatten().copied().collect()
    }

    /// The pages that a job uses, or nothing when what is written is not pages.
    fn pages(&self, kind: Kind, cx: &App) -> Option<Vec<usize>> {
        if !kind.by_page() {
            return Some((0..self.count()).collect());
        }
        // Any job but one to extract reads them alike.
        let job = match kind {
            Kind::Extract => Job::Extract { each: false },
            _ => Job::SplitAtCuts,
        };
        job.pages(&self.used.read(cx).value(), self.count())
    }
}

/// A page of a file of the table: the key of its row, and the page.
type Place = (usize, usize);

/// What was made last.
struct Outcome {
    files: Vec<PathBuf>,
    message: SharedString,
    notes: Vec<SharedString>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shown {
    #[default]
    Files,
    Pages,
}

pub(super) struct Tools {
    kind: Kind,
    shown: Shown,
    rows: Vec<Row>,
    next_key: usize,
    options: Options,
    fields: Option<Fields>,
    folder: Option<PathBuf>,
    /// Holds the files whose pages show.
    session: Session,
    busy: bool,
    /// The job that runs.
    work: Arc<Work>,
    outcome: Option<Outcome>,
    error: Option<Diagnostic>,
    table: PageScrollbar<UniformListScrollHandle>,
    pages: PageScrollbar<ScrollHandle>,
    side: PageScrollbar<ScrollHandle>,
    /// The page that Shift-click extends from.
    anchor: Option<Place>,
    /// The pages of the new PDF as somebody arranged them, and else as the tool does.
    order: Option<Vec<Place>>,
    /// The pages that are selected there, to move them together.
    picked: BTreeSet<Place>,
    picked_from: Option<Place>,
    made: PageScrollbar<ScrollHandle>,
    /// The page below the pointer, and the one that is shown large, each with
    /// whether it is of the new PDF.
    under: Option<(Place, bool)>,
    large: Option<(Place, bool)>,
    /// The saved settings that these are.
    chosen: Option<String>,
    /// The name of new ones is being written.
    naming: bool,
}

impl Default for Tools {
    fn default() -> Self {
        let mut session = Session::new();
        session.set_javascript(false);
        Self {
            kind: Kind::default(),
            shown: Shown::default(),
            rows: Vec::new(),
            next_key: 0,
            options: Options::default(),
            fields: None,
            folder: None,
            session,
            busy: false,
            work: Arc::default(),
            outcome: None,
            error: None,
            table: PageScrollbar::new(UniformListScrollHandle::new()),
            pages: PageScrollbar::new(ScrollHandle::default()),
            side: PageScrollbar::new(ScrollHandle::default()),
            anchor: None,
            order: None,
            picked: BTreeSet::new(),
            picked_from: None,
            made: PageScrollbar::new(ScrollHandle::default()),
            under: None,
            large: None,
            chosen: None,
            naming: false,
        }
    }
}

fn typed(field: &Entity<InputState>, cx: &App) -> String {
    field.read(cx).value().trim().replace(',', ".")
}

impl Tools {
    pub(super) fn kind(&self) -> Kind {
        self.kind
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(super) fn ready_for_capture(&self) -> bool {
        !self.busy
            && !self
                .rows
                .iter()
                .any(|row| matches!(row.state, State::Reading))
    }

    /// Something is changed, so what was made is not what this makes.
    fn touched(&mut self) {
        self.outcome = None;
        self.error = None;
    }

    /// The job as it is set, or what to do first.
    fn job(&self, cx: &App) -> Result<Job, &'static str> {
        let fields = self.fields.as_ref().ok_or(key("tools-need-files"))?;
        let options = &self.options;
        let paper = |paper: Option<usize>| paper.map(|paper| PAPERS[paper].1);
        Ok(match self.kind {
            Kind::Combine => Job::Bind(Binding {
                index: options.contents,
                bookmarks: options.bookmarks,
                paper: paper(options.paper),
                names: options.names,
                right_hand: options.right_hand,
                ..Binding::default()
            }),
            Kind::Bundle => Job::Bind(Binding {
                exhibits: Some(options.lettered),
                index: options.index,
                covers: options.covers,
                stamp: options.stamp,
                numbers: options.numbers,
                ..Binding::default()
            }),
            Kind::Mix => {
                self.run(cx).ok_or(key("tools-invalid-count"))?;
                Job::Mix
            }
            Kind::Split => match options.by {
                SplitBy::Cuts => Job::SplitAtCuts,
                SplitBy::Count => typed(&fields.count, cx)
                    .parse()
                    .ok()
                    .filter(|count| *count > 0)
                    .map(Job::SplitEvery)
                    .ok_or(key("tools-invalid-count"))?,
                SplitBy::Size => typed(&fields.megabytes, cx)
                    .parse::<f64>()
                    .ok()
                    .filter(|size| *size > 0. && size.is_finite())
                    .map(|size| Job::SplitBySize((size * 1_000_000.) as usize))
                    .ok_or(key("tools-invalid-megabytes"))?,
            },
            Kind::Extract => Job::Extract { each: options.each },
            Kind::Rotate => Job::Rotate {
                degrees: options.degrees,
                which: options.which,
            },
            Kind::Resize => Job::Resize {
                size: match options.size {
                    Some(paper) => PAPERS[paper].1,
                    None => {
                        let side = |field| {
                            length(&typed(field, cx))
                                .map(f64::from)
                                // What Acrobat opens: up to 200 inches a side.
                                .filter(|side| (36. ..=14_400.).contains(side))
                                .ok_or(key("resize-invalid"))
                        };
                        [side(&fields.width)?, side(&fields.height)?]
                    }
                },
                turns: options.size.is_some(),
                fill: options.fill,
            },
            Kind::Crop => {
                let margins = self.margins(cx).ok_or(key("crop-invalid"))?;
                if margins == [0.; 4] {
                    return Err(key("tools-need-margins"));
                }
                Job::Crop(margins)
            }
            Kind::Export => Job::Export {
                format: options.format,
                dpi: options.dpi,
            },
            Kind::Searchable => Job::Searchable,
            Kind::Reduce => Job::Reduce {
                smallest: options.smallest,
            },
            Kind::Clean => Job::Clean(Cleaning {
                strength: options.strength,
                straighten: options.straighten,
                photos: options.photos,
            }),
            Kind::Watermark => {
                let text = fields.watermark.read(cx).value().trim().to_owned();
                if text.is_empty() {
                    return Err(key("tools-need-watermark"));
                }
                let mark = Watermark {
                    text,
                    opacity: f64::from(options.strong) / 100.,
                    rotation: if options.diagonal { 45. } else { 0. },
                    behind: options.behind,
                    ..Watermark::default()
                };
                if mark.first_undrawable().is_some() {
                    return Err(key("tools-invalid-watermark"));
                }
                Job::Watermark(mark)
            }
            Kind::Bates => {
                let number = |field| typed(field, cx).parse::<u64>().ok();
                let format = BatesFormat {
                    start: number(&fields.start).ok_or(key("tools-invalid-start"))?,
                    digits: number(&fields.digits)
                        .and_then(|digits| digits.try_into().ok())
                        .ok_or(key("tools-invalid-start"))?,
                    prefix: fields.prefix.read(cx).value().to_string(),
                    suffix: String::new(),
                    position: options.position,
                };
                format.check().map_err(|_| key("tools-invalid-start"))?;
                Job::Bates {
                    format,
                    by_number: options.by_number,
                }
            }
            Kind::Flatten => {
                if !options.comments && !options.fields {
                    return Err(key("tools-need-choice"));
                }
                Job::Flatten {
                    comments: options.comments,
                    fields: options.fields,
                }
            }
            Kind::Hidden => {
                let which = options.hidden.iter();
                let which: Vec<_> = which.filter_map(|id| Hidden::from_id(id)).collect();
                if which.is_empty() {
                    return Err(key("tools-need-choice"));
                }
                Job::Hidden(which)
            }
            Kind::Protect => {
                let password = |field: &Entity<InputState>| {
                    Some(field.read(cx).value().to_string()).filter(|text| !text.is_empty())
                };
                let [open, change] = fields.passwords.each_ref().map(password);
                if open.is_none() && change.is_none() {
                    return Err(key("tools-need-password"));
                }
                if open == change {
                    return Err(key("tools-same-passwords"));
                }
                Job::Protect(Protection {
                    open_password: open,
                    permissions_password: change,
                    printing: match options.printing {
                        true => Printing::High,
                        false => Printing::None,
                    },
                    copy: options.copying,
                    ..Protection::default()
                })
            }
        })
    }

    fn margins(&self, cx: &App) -> Option<[f32; 4]> {
        let fields = self.fields.as_ref()?;
        let [left, top, right, bottom] = fields
            .margins
            .each_ref()
            .map(|margin| length(&margin.read(cx).value()));
        Some([left?, top?, right?, bottom?])
    }

    /// The job and what it makes, or what to do first.
    fn plan(&self, cx: &App) -> Result<(Job, Vec<Planned>), &'static str> {
        if self.rows.is_empty() {
            return Err(key("tools-need-files"));
        }
        let job = self.job(cx)?;
        if self
            .rows
            .iter()
            .any(|row| matches!(row.state, State::Failed(_)))
        {
            return Err(key("tools-need-readable"));
        }
        if self
            .rows
            .iter()
            .any(|row| matches!(row.state, State::Reading))
        {
            return Err(key("tools-reading"));
        }
        let files = self
            .rows
            .iter()
            .map(|row| {
                Some((
                    make::stem(&row.path),
                    row.pages(self.kind, cx)?,
                    row.count(),
                    row.cuts(),
                ))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or(key("tools-need-pages"))?;
        let order = self.places(cx);
        let planned = make::plan(&job, &self.name(cx), &files, &order);
        match self.kind {
            _ if self.arranges() && order.is_empty() => return Err(key("tools-need-chosen")),
            Kind::Combine | Kind::Mix if files.len() < 2 && self.order.is_none() => {
                return Err(key("tools-need-second"));
            }
            Kind::Extract if files.iter().all(|(_, used, ..)| used.is_empty()) => {
                return Err(key("tools-need-chosen"));
            }
            // As many as there were, each as it was.
            Kind::Split
                if !matches!(job, Job::SplitBySize(_))
                    && planned.len() == files.len()
                    && files.iter().all(|(_, used, count, _)| used.len() == *count) =>
            {
                return Err(match self.options.by {
                    SplitBy::Cuts => key("tools-need-cuts"),
                    _ => key("tools-need-fewer"),
                });
            }
            _ => {}
        }
        Ok((job, planned))
    }

    /// The name of the one PDF it makes, without `.pdf`.
    fn name(&self, cx: &App) -> String {
        let typed = self
            .fields
            .as_ref()
            .map(|fields| fields.name.read(cx).value());
        let typed = typed.as_deref().unwrap_or_default().trim();
        let name = match typed.len().checked_sub(4) {
            Some(at) if typed.is_char_boundary(at) && typed[at..].eq_ignore_ascii_case(".pdf") => {
                &typed[..at]
            }
            _ => typed,
        };
        match name.trim() {
            "" => self.kind.file_name().to_string(),
            name => name.replace(['/', '\\', ':'], "-"),
        }
    }

    /// Where it saves: the folder that was chosen, or else that of the first file.
    fn folder(&self) -> Option<PathBuf> {
        #[cfg(all(target_os = "macos", feature = "layout-capture"))]
        if let Some(folder) = std::env::var_os("PDF_CAPTURE_OUT") {
            return Some(folder.into());
        }
        let first = || Some(self.rows.first()?.path.parent()?.to_owned());
        self.folder.clone().or_else(first)
    }

    fn change(
        &mut self,
        change: impl FnOnce(&mut Options),
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if !self.busy {
            let before = (self.options.backwards, self.run(cx));
            change(&mut self.options);
            self.touched();
            if before != (self.options.backwards, self.run(cx)) {
                self.deal_again(window, cx);
            }
            cx.notify();
        }
    }

    /// How many pages of a file go at a time.
    fn run(&self, cx: &App) -> Option<usize> {
        let run = typed(&self.fields.as_ref()?.run, cx).parse().ok()?;
        (run > 0).then_some(run)
    }

    /// Whether one arranges the pages of the one PDF that this makes.
    fn arranges(&self) -> bool {
        match self.kind {
            Kind::Combine | Kind::Mix => true,
            Kind::Extract => !self.options.each,
            _ => false,
        }
    }

    fn deal(&self, used: &[Vec<usize>], cx: &App) -> Vec<Place> {
        let mix =
            (self.kind == Kind::Mix).then(|| (self.options.backwards, self.run(cx).unwrap_or(1)));
        let pages = make::deal(used, mix).into_iter();
        pages
            .map(|(row, page)| (self.rows[row].key, page))
            .collect()
    }

    /// The pages of the one new PDF, in their order.
    fn sequence(&self, cx: &App) -> Vec<Place> {
        if let Some(order) = self.order.as_ref().filter(|_| self.arranges()) {
            return order.clone();
        }
        let used = self.rows.iter();
        let used: Vec<_> = used
            .map(|row| row.pages(self.kind, cx).unwrap_or_default())
            .collect();
        self.deal(&used, cx)
    }

    /// The same, by the place of the file in the table.
    fn places(&self, cx: &App) -> Vec<Place> {
        let index: HashMap<_, _> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| (row.key, index))
            .collect();
        let sequence = self.sequence(cx).into_iter();
        sequence
            .filter_map(|(key, page)| Some((*index.get(&key)?, page)))
            .collect()
    }

    /// Arranges the new PDF by hand. The fields of the pages say the same.
    fn arrange(&mut self, order: Vec<Place>, window: &mut Window, cx: &mut Context<Workspace>) {
        for row in &mut self.rows {
            row.has_joined |= row.look().is_some();
            let used: Vec<_> = order
                .iter()
                .filter(|(key, _)| *key == row.key)
                .map(|(_, page)| *page)
                .collect();
            row.used.update(cx, |field, cx| {
                field.set_placeholder(tr("tools-none"), window, cx);
                let text = make::written_pages(&used);
                if field.value() != text.as_str() {
                    field.set_value(text, window, cx);
                }
            });
        }
        self.picked.retain(|place| order.contains(place));
        self.order = Some(order);
        self.touched();
        cx.notify();
    }

    /// Leaves the arrangement to the tool again, with all pages.
    fn start_over(&mut self, window: &mut Window, cx: &mut Context<Workspace>) {
        if self.busy {
            return;
        }
        self.order = None;
        self.picked.clear();
        for row in &self.rows {
            row.used
                .update(cx, |field, cx| field.set_value("", window, cx));
        }
        self.show_what_empty_means(window, cx);
        self.touched();
        cx.notify();
    }

    fn show_what_empty_means(&self, window: &mut Window, cx: &mut Context<Workspace>) {
        let empty = match self.order.is_some() && self.arranges() {
            true => tr("tools-none"),
            false => self.kind.empty_pages(),
        };
        for row in &self.rows {
            row.used.update(cx, |field, cx| {
                field.set_placeholder(empty.clone(), window, cx);
            });
        }
    }

    /// Puts what was arranged in turn once more, as the files or the options are now.
    fn deal_again(&mut self, window: &mut Window, cx: &mut Context<Workspace>) {
        let Some(order) = &self.order else {
            return;
        };
        let used: Vec<_> = self
            .rows
            .iter()
            .map(|row| {
                let pages = order.iter().filter(|(key, _)| *key == row.key);
                let mut pages: Vec<_> = pages.map(|(_, page)| *page).collect();
                if self.kind == Kind::Mix {
                    pages.sort_unstable();
                }
                pages
            })
            .collect();
        let order = self.deal(&used, cx);
        self.arrange(order, window, cx);
    }

    /// Pages were written in the field of a file.
    fn pages_written(&mut self, key: usize, window: &mut Window, cx: &mut Context<Workspace>) {
        self.touched();
        cx.notify();
        if self.order.is_none() {
            return;
        }
        if !self.arranges() {
            self.order = None;
            return;
        }
        let Some(row) = self.rows.iter().find(|row| row.key == key) else {
            return;
        };
        let used = match row.used.read(cx).value().trim().is_empty() {
            true => Some(Vec::new()),
            false => row.pages(self.kind, cx),
        };
        let Some(used) = used else {
            return;
        };
        let mut order = self.sequence(cx);
        let at = order.iter().position(|(of, _)| *of == key);
        let at = at.unwrap_or(order.len());
        order.retain(|(of, _)| *of != key);
        order.splice(at..at, used.into_iter().map(|page| (key, page)));
        self.picked.retain(|place| order.contains(place));
        self.order = Some(order);
        self.show_what_empty_means(window, cx);
    }

    /// A file was read. The pages of a new one come after those that were arranged.
    fn join(&mut self, key: usize, window: &mut Window, cx: &mut Context<Workspace>) {
        let Some(row) = self.rows.iter_mut().find(|row| row.key == key) else {
            return;
        };
        let count = row.count();
        let is_new = row.look().is_some() && !std::mem::replace(&mut row.has_joined, true);
        if let Some(mut order) = self.order.clone() {
            order.retain(|(of, page)| *of != key || *page < count);
            if is_new && self.kind != Kind::Extract {
                order.extend((0..count).map(|page| (key, page)));
            }
            self.arrange(order, window, cx);
        }
    }

    /// Puts pages before another, or at the end. Those of the new PDF move there.
    fn place(
        &mut self,
        pages: &[Place],
        before: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if self.busy {
            return;
        }
        let mut order = self.sequence(cx);
        let at = before.and_then(|before| order.iter().position(|place| *place == before));
        let at = at.unwrap_or(order.len());
        let moved = |place: &Place| pages.contains(place);
        let at = at - order[..at].iter().filter(|place| moved(place)).count();
        order.retain(|place| !moved(place));
        order.splice(at..at, pages.iter().copied());
        self.arrange(order, window, cx);
    }

    fn leave_out(&mut self, pages: &[Place], window: &mut Window, cx: &mut Context<Workspace>) {
        if self.busy {
            return;
        }
        let mut order = self.sequence(cx);
        order.retain(|place| !pages.contains(place));
        self.arrange(order, window, cx);
    }

    /// A click on a page of the new PDF selects it, to move it with others.
    fn pick(&mut self, place: Place, modifiers: Modifiers, cx: &mut Context<Workspace>) {
        let from = self.picked_from.replace(place);
        if modifiers.shift {
            let order = self.sequence(cx);
            let at = |place| order.iter().position(|one| *one == place);
            if let Some((from, to)) = from.and_then(at).zip(at(place)) {
                self.picked.extend(&order[from.min(to)..=from.max(to)]);
            }
        } else if modifiers.secondary(cx) {
            if !self.picked.remove(&place) {
                self.picked.insert(place);
            }
        } else {
            self.picked = [place].into();
        }
        cx.notify();
    }

    /// The pages that go with one of the new PDF: all selected ones when it is of them.
    fn together(&self, place: Place, order: &[Place]) -> Vec<Place> {
        match self.picked.contains(&place) {
            true => {
                let picked = order.iter().filter(|place| self.picked.contains(place));
                picked.copied().collect()
            }
            false => vec![place],
        }
    }

    fn move_row(
        &mut self,
        from: usize,
        to: usize,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if !self.busy && from != to && from.max(to) < self.rows.len() {
            let row = self.rows.remove(from);
            self.rows.insert(to, row);
            self.touched();
            self.deal_again(window, cx);
            cx.notify();
        }
    }

    fn take_out(&mut self, key: usize, window: &mut Window) {
        if self.busy {
            return;
        }
        if let Some(index) = self.rows.iter().position(|row| row.key == key) {
            let mut row = self.rows.remove(index);
            row.preview.close(&mut self.session, window);
            if let Some(order) = &mut self.order {
                order.retain(|(of, _)| *of != key);
            }
            self.picked.retain(|(of, _)| *of != key);
            (self.under, self.large) = (None, None);
            if self.rows.is_empty() {
                self.order = None;
            }
            self.touched();
        }
    }

    fn clear(&mut self, window: &mut Window) {
        if !self.busy {
            for mut row in std::mem::take(&mut self.rows) {
                row.preview.close(&mut self.session, window);
            }
            self.order = None;
            self.picked.clear();
            (self.under, self.large) = (None, None);
            self.touched();
        }
    }

    /// Lets go of the pictures when the tab closes, and of the files.
    pub(super) fn close(&mut self, window: &mut Window, cx: &mut Context<Workspace>) {
        self.clear(window);
        self.folder = None;
        // Nobody else at this computer should find them here.
        for password in self.fields.iter().flat_map(|fields| &fields.passwords) {
            password.update(cx, |field, cx| field.set_value("", window, cx));
        }
    }

    fn row_mut(&mut self, key: usize) -> Option<&mut Row> {
        self.rows.iter_mut().find(|row| row.key == key)
    }

    /// A click on a page: starts a new PDF there, or uses the page or leaves it out.
    fn click_page(
        &mut self,
        key: usize,
        page: usize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let (kind, arranges) = (self.kind, self.arranges());
        let anchor = self.anchor.replace((key, page));
        if self.busy || !kind.by_page() {
            return;
        }
        let Some(row) = self.rows.iter_mut().find(|row| row.key == key) else {
            return;
        };
        if kind == Kind::Split {
            if page > 0 {
                let mut cuts: BTreeSet<_> = row.cuts().into_iter().collect();
                if !cuts.remove(&page) {
                    cuts.insert(page);
                }
                row.cuts = Some(cuts);
                self.options.by = SplitBy::Cuts;
            }
        } else if arranges {
            let pages: Vec<_> = range_from(anchor, key, page, extend)
                .map(|page| (key, page))
                .collect();
            let order = self.sequence(cx);
            if order.contains(&(key, page)) {
                self.leave_out(&pages, window, cx);
            } else {
                let new = pages.into_iter().filter(|place| !order.contains(place));
                self.place(&new.collect::<Vec<_>>(), None, window, cx);
            }
            return;
        } else {
            let mut used = row.pages(kind, cx).unwrap_or_default();
            let takes = !used.contains(&page);
            let range = range_from(anchor, key, page, extend);
            if takes {
                let in_order = used.is_sorted();
                used.extend(
                    range
                        .filter(|page| !used.contains(page))
                        .collect::<Vec<_>>(),
                );
                if in_order {
                    used.sort_unstable();
                }
            } else {
                used.retain(|page| !range.contains(page));
            }
            let all = used.iter().copied().eq(0..row.count());
            let text = match kind {
                // An empty field is all pages, so one always stays.
                _ if used.is_empty() && kind != Kind::Extract => return,
                Kind::Extract => make::written_pages(&used),
                _ if all => String::new(),
                _ => make::written_pages(&used),
            };
            row.used
                .update(cx, |field, cx| field.set_value(text, window, cx));
        }
        self.touched();
        cx.notify();
    }
}

/// The page that was clicked, or all from the last one to it.
fn range_from(
    anchor: Option<Place>,
    key: usize,
    page: usize,
    extend: bool,
) -> std::ops::RangeInclusive<usize> {
    match anchor {
        Some((from, start)) if extend && from == key => start.min(page)..=start.max(page),
        _ => page..=page,
    }
}

/// Reads a file as the tools use it.
fn look(path: &Path, open: &OpenFiles) -> Result<Look, Trouble> {
    use pdfcraft_render::OpenError;

    let failed = |error: &dyn std::fmt::Display| Trouble {
        message: crate::l10n::engine_message(error).into(),
        locked: false,
    };
    let mut session = Session::new();
    session.set_javascript(false);
    let bytes = as_pdf(path, open).map_err(|error| failed(&error))?;
    let password = open.get(path).and_then(|(_, password)| password.as_ref());
    let id = session
        .open(
            file_name(path),
            None,
            bytes,
            password.map(|password| password.as_str()),
        )
        .map_err(|error| match error {
            OpenError::NeedsPassword | OpenError::WrongPassword => Trouble {
                message: tr("tools-locked"),
                locked: true,
            },
            error => failed(&error),
        })?;
    let doc = session.get(id).expect("opened above");
    let pages = &doc.info.pages;
    if pages.is_empty() {
        let mut args = FluentArgs::new();
        args.set("name", file_name(path));
        return Err(failed(&tr_args("pdf-bundle-empty-source", &args)));
    }
    let marks = session.bookmark_splits(id).into_iter();
    Ok(Look {
        marks: marks
            .map(|(page, _)| page)
            .filter(|page| (1..pages.len()).contains(page))
            .collect(),
        pages: pages.iter().map(|page| [page.width, page.height]).collect(),
    })
}

/// A path that no file has: `Combined.pdf`, or else `Combined 2.pdf`.
fn free_path(folder: &Path, name: &str, extension: &str) -> PathBuf {
    let path = |number: usize| match number {
        1 => folder.join(format!("{name}{extension}")),
        _ => folder.join(format!("{name} {number}{extension}")),
    };
    (1..)
        .map(path)
        .find(|path| path.symlink_metadata().is_err())
        .expect("a number that is free")
}

struct Run {
    job: Job,
    sources: Vec<Source>,
    order: Vec<Place>,
    open: OpenFiles,
    name: String,
    folder: PathBuf,
    /// A new folder in that one, for the parts.
    own_folder: Option<String>,
    journal: PathBuf,
    work: Arc<Work>,
}

type Written = Vec<(PathBuf, publish::Publish)>;

impl Run {
    /// Makes the PDFs and saves each under a name that is free. What was saved
    /// before something failed comes back too.
    fn start(self) -> (Written, gpui_kit::Result<()>) {
        let mut written = Written::new();
        let result = (|| {
            let made = make::make(
                &self.job,
                &self.sources,
                &self.open,
                &self.name,
                &self.order,
                &self.work,
            )?;
            if made.is_empty() {
                return Ok(());
            }
            let folder = match &self.own_folder {
                Some(name) => {
                    let folder = free_path(&self.folder, name, "");
                    fs::create_dir(&folder)?;
                    publish::sync_directory(&self.folder)?;
                    folder
                }
                None => self.folder,
            };
            for output in made {
                let path = free_path(&folder, &output.name, &format!(".{}", output.extension));
                let publish = publish_output(&self.journal, &path, &output.bytes)?;
                written.push((path, publish));
            }
            Ok(())
        })();
        (written, result)
    }
}

impl Workspace {
    pub(super) fn tool_bindings(root: Div, cx: &Context<Self>) -> Div {
        macro_rules! tools {
            ($root:expr, $($action:ident => $kind:ident),*) => {
                $root$(.on_command(cx.listener(|workspace, _: &$action, window, cx| {
                    workspace.choose_tool(Kind::$kind, window, cx);
                })))*
            };
        }
        tools!(root, CombineFiles => Combine, CreateBundle => Bundle, MixPages => Mix,
            SplitFiles => Split, ExtractPages => Extract, RotateFiles => Rotate,
            ResizeFiles => Resize, CropFiles => Crop, ExportFiles => Export, SearchableFiles => Searchable, ReduceFiles => Reduce, CleanScans => Clean, WatermarkFiles => Watermark, NumberFiles => Bates, FlattenFiles => Flatten, StripFiles => Hidden, ProtectFiles => Protect)
        .on_command(cx.listener(|workspace, _: &NewTab, window, cx| {
            workspace.show_screen(Screen::New, cx);
            workspace.focus.focus(window, cx);
        }))
    }

    /// Opens a tool with the files that are selected in the Explorer, and else
    /// with those it has, or the PDF one was reading.
    pub(super) fn choose_tool(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let picked = std::mem::take(&mut self.window_state.explorer_picks);
        self.use_tool(kind, picked.into_iter().collect(), window, cx);
    }

    pub(super) fn use_tool(
        &mut self,
        kind: Kind,
        files: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.open() || self.window_state.settings.is_some() || self.tools.busy {
            return;
        }
        let was_in_front = self.screens.active == Some(Screen::Tools);
        let read = self.document_in_front();
        self.leave_new_tab();
        self.show_screen(Screen::Tools, cx);
        self.init_tool_fields(window, cx);
        // What was made is done with, so the next begins afresh.
        if self.tools.outcome.is_some() && !was_in_front {
            self.tools.clear(window);
        }
        self.set_tool_kind(kind, window, cx);
        let known: Vec<_> = self.tools.rows.iter().map(|row| row.path.clone()).collect();
        let mut files: Vec<_> = files
            .into_iter()
            .filter(|path| !known.contains(path))
            .collect();
        let mut reading = None;
        if known.is_empty()
            && files.is_empty()
            && !was_in_front
            && let Some(tab) = read.and_then(|id| self.documents.get_id(id))
        {
            files.push(tab.path.clone());
            reading = Some(tab.id);
        }
        self.add_tool_files(files, window, cx);
        if let Some(id) = reading {
            self.bring_selected_pages(id, window, cx);
        }
        self.refresh_tool_files(window, cx);
        self.panel_pending = Some(Panel::Tools);
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// The pages selected in Organize are the ones to extract, or where to split.
    fn bring_selected_pages(&mut self, id: DocId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.session.get(id) else {
            return;
        };
        let Some(pages) = self.organizer.pages(doc) else {
            return;
        };
        let pages: Vec<_> = pages.iter().copied().collect();
        let Some(row) = self.tools.rows.first_mut() else {
            return;
        };
        match self.tools.kind {
            Kind::Extract => {
                let text = make::written_pages(&pages);
                row.used
                    .update(cx, |field, cx| field.set_value(text, window, cx));
            }
            Kind::Split if pages.iter().any(|page| *page > 0) && pages.len() > 1 => {
                row.cuts = Some(pages.into_iter().filter(|page| *page > 0).collect());
            }
            _ => {}
        }
    }

    fn set_tool_kind(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let tools = &mut self.tools;
        let before = std::mem::replace(&mut tools.kind, kind);
        if before == kind && !tools.rows.is_empty() {
            return;
        }
        tools.touched();
        tools.anchor = None;
        (tools.under, tools.large) = (None, None);
        (tools.chosen, tools.naming) = (None, false);
        tools.show_what_empty_means(window, cx);
        tools.shown = match kind.starts_with_pages() {
            true => Shown::Pages,
            false => Shown::Files,
        };
        // A name that somebody typed stays.
        if let Some(fields) = &tools.fields
            && [before.file_name(), "".into()].contains(&fields.name.read(cx).value())
        {
            fields.name.update(cx, |name, cx| {
                name.set_value(kind.file_name(), window, cx);
            });
        }
        cx.notify();
    }

    fn init_tool_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.fields.is_some() {
            return;
        }
        let mut changes = Vec::new();
        let mut field = |value: SharedString, by: Option<SplitBy>, deals: bool| {
            let field = cx.new(|cx| InputState::new(window, cx).default_value(value));
            let changed = move |workspace: &mut Self,
                                _: &Entity<InputState>,
                                event: &InputEvent,
                                window: &mut Window,
                                cx: &mut Context<Self>| {
                if matches!(event, InputEvent::Change) {
                    workspace.tools.touched();
                    if deals {
                        workspace.tools.deal_again(window, cx);
                    }
                    // To write how many is to choose it.
                    if let Some(by) = by {
                        workspace.tools.options.by = by;
                    }
                    cx.notify();
                }
            };
            changes.push(cx.subscribe_in(&field, window, changed));
            field
        };
        let fields = Fields {
            name: field(self.tools.kind.file_name(), None, false),
            run: field("1".into(), None, true),
            count: field("1".into(), Some(SplitBy::Count), false),
            megabytes: field("10".into(), Some(SplitBy::Size), false),
            width: field(written(PAPERS[0].1[0] as f32).into(), None, false),
            height: field(written(PAPERS[0].1[1] as f32).into(), None, false),
            margins: [(); 4].map(|()| field(written(0.).into(), None, false)),
            watermark: field(tr("tools-watermark-text"), None, false),
            prefix: field("".into(), None, false),
            start: field("1".into(), None, false),
            digits: field("6".into(), None, false),
            passwords: [(); 2].map(|()| field("".into(), None, false)),
            saved: field("".into(), None, false),
            _changes: changes,
        };
        for password in &fields.passwords {
            password.update(cx, |field, cx| field.set_masked(true, window, cx));
        }
        self.tools.fields = Some(fields);
    }

    /// What a file is now, in its tab or else on the disk.
    fn seen(&self, path: &Path) -> Seen {
        let tab = self.documents.iter().find(|tab| tab.path == path);
        if let Some(doc) = tab.and_then(|tab| self.session.get(tab.id)) {
            return Seen::Tab(doc.id, doc.edit_generation());
        }
        let file = path.metadata().ok();
        Seen::Disk(
            file.as_ref().and_then(|file| file.modified().ok()),
            file.map_or(0, |file| file.len()),
        )
    }

    /// Adds files, and those of folders, at the end of the table.
    pub(super) fn add_tool_files(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tools.busy {
            return;
        }
        let files = paths.into_iter().flat_map(|path| match path.is_dir() {
            true => shell::explorer::files::<ToolFiles>(path, || false),
            false => vec![path],
        });
        let files: Vec<_> = files
            .map(|path| std::path::absolute(&path).unwrap_or(path))
            .collect();
        if files.is_empty() {
            return;
        }
        let all = self.tools.kind.empty_pages();
        for path in files {
            let all = all.clone();
            let used = cx.new(|cx| InputState::new(window, cx).placeholder(all));
            self.tools.next_key += 1;
            let key = self.tools.next_key;
            let change = cx.subscribe_in(
                &used,
                window,
                move |workspace, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        workspace.tools.pages_written(key, window, cx);
                    }
                },
            );
            let file = path.metadata().ok();
            self.tools.rows.push(Row {
                key,
                size: file.as_ref().map_or(0, |file| file.len()),
                changed: file.and_then(|file| file.modified().ok()),
                seen: self.seen(&path),
                path,
                state: State::Reading,
                used,
                cuts: None,
                preview: Preview::default(),
                has_joined: false,
                _change: change,
            });
        }
        self.tools.show_what_empty_means(window, cx);
        self.tools.touched();
        self.read_tool_files(window, cx);
        cx.notify();
    }

    /// Reads again the files that changed since, as when one goes back to the tools.
    pub(super) fn refresh_tool_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.busy {
            return;
        }
        let changed: Vec<_> = self
            .tools
            .rows
            .iter()
            .map(|row| (row.key, self.seen(&row.path)))
            .collect();
        let mut again = false;
        for (key, seen) in changed {
            let Tools { rows, session, .. } = &mut self.tools;
            let Some(row) = rows.iter_mut().find(|row| row.key == key) else {
                continue;
            };
            if row.seen != seen {
                let file = row.path.metadata().ok();
                row.size = file.as_ref().map_or(0, |file| file.len());
                row.changed = file.and_then(|file| file.modified().ok());
                row.seen = seen;
                row.state = State::Reading;
                row.preview.close(session, window);
                again = true;
            }
        }
        if again {
            self.read_tool_files(window, cx);
            cx.notify();
        }
    }

    fn read_tool_files(&self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting: Vec<_> = self
            .tools
            .rows
            .iter()
            .filter(|row| matches!(row.state, State::Reading))
            .map(|row| (row.key, row.path.clone(), row.seen))
            .collect();
        // What cannot be written now says so when the tool runs.
        let open = Arc::new(self.open_files().unwrap_or_default());
        cx.spawn_in(window, async move |workspace, cx| {
            for (key, path, seen) in waiting {
                let open = open.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move { look(&path, &open) })
                    .await;
                let shown = workspace.update_in(cx, |workspace, window, cx| {
                    if let Some(row) = workspace.tools.row_mut(key)
                        && row.seen == seen
                    {
                        row.state = match read {
                            Ok(look) => State::Ready(look),
                            Err(trouble) => State::Failed(trouble),
                        };
                        workspace.tools.join(key, window, cx);
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn pick_tool_files(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(all(target_os = "macos", feature = "layout-capture"))]
        if let Some(files) = std::env::var_os("PDF_CAPTURE_FILES") {
            let files: Vec<_> = std::env::split_paths(&files).collect();
            return self.add_tool_files(files, window, cx);
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some(tr("tools-add")),
        });
        cx.spawn_in(window, async move |workspace, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = workspace.update_in(cx, |workspace, window, cx| {
                    workspace.add_tool_files(paths, window, cx);
                });
            }
        })
        .detach();
    }

    fn pick_tool_folder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("tools-choose-folder")),
        });
        cx.spawn_in(window, async move |workspace, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.tools.folder = paths.into_iter().next();
                    workspace.tools.touched();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn run_tool(&mut self, cx: &mut Context<Self>) {
        if self.tools.busy {
            return;
        }
        let Ok((job, planned)) = self.tools.plan(cx) else {
            return;
        };
        let Some(folder) = self.tools.folder() else {
            return;
        };
        let failed = |error: &dyn std::fmt::Display| {
            Diagnostic::new(key("pdf-copy-error"), FluentArgs::new(), error)
        };
        let (open, journal) = match (self.open_files(), self.publish_directory()) {
            (Ok(open), Ok(journal)) => (open, journal),
            (Err(error), _) => {
                self.tools.error = Some(failed(&error));
                return cx.notify();
            }
            (_, Err(error)) => {
                self.tools.error = Some(failed(&error));
                return cx.notify();
            }
        };
        let sources: Vec<_> = self
            .tools
            .rows
            .iter()
            .map(|row| Source {
                path: row.path.clone(),
                used: match self.tools.kind.by_page() {
                    true => row.used.read(cx).value().to_string(),
                    false => String::new(),
                },
                cuts: row.cuts(),
            })
            .collect();
        let own_folder = (self.tools.makes_folder() && self.tools.options.own_folder).then(|| {
            let label = match self.tools.kind {
                Kind::Export => "tools-pictures-of",
                _ => "split-folder-name",
            };
            make::named(label, &make::stem(&sources[0].path))
        });
        let order = self.tools.places(cx);
        let opens = self.tools.opens(&planned);
        let run = Run {
            job,
            sources,
            order,
            open,
            name: self.tools.name(cx),
            folder,
            own_folder,
            journal,
            work: Arc::default(),
        };
        self.tools.touched();
        self.tools.busy = true;
        self.tools.work = run.work.clone();
        cx.notify();
        // Shows how far it is.
        cx.spawn(async move |workspace, cx| {
            loop {
                let timer = cx.background_executor().timer(Duration::from_millis(200));
                timer.await;
                let busy = workspace.update(cx, |workspace, cx| {
                    cx.notify();
                    workspace.tools.busy
                });
                if !busy.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |workspace, cx| {
            let (written, result) = cx
                .background_executor()
                .spawn(async move { run.start() })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.tools.busy = false;
                let mut files = Vec::new();
                for (path, output) in written {
                    workspace.finish_output(&path, output);
                    files.push(path);
                }
                match result {
                    Ok(()) => {
                        let folder = files.first().and_then(|path| path.parent());
                        let mut args = FluentArgs::new();
                        args.set("count", files.len());
                        args.set("folder", folder.map(file_name).unwrap_or_default());
                        workspace.tools.outcome = Some(Outcome {
                            message: match files.is_empty() {
                                true => tr("tools-saved-nothing"),
                                false => tr_args("tools-saved", &args),
                            },
                            notes: workspace.tools.work.notes(),
                            files: files.clone(),
                        });
                        if opens {
                            workspace.queue_open(files, cx);
                        }
                    }
                    // Somebody stopped it, and nothing was saved.
                    Err(_) if workspace.tools.work.cancel.is_cancelled() && files.is_empty() => {}
                    Err(error) => {
                        workspace.tools.error = Some(Diagnostic::new(
                            key("pdf-copy-error"),
                            FluentArgs::new(),
                            error,
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Tools {
    /// One PDF opens when it is done. Many do so only when that was asked for.
    fn opens(&self, planned: &[Planned]) -> bool {
        // This app does not read what an export makes.
        self.kind != Kind::Export && self.options.open.unwrap_or(planned.len() == 1)
    }

    /// Many files, that are better kept together.
    fn makes_folder(&self) -> bool {
        match self.kind {
            Kind::Split => true,
            Kind::Export => self.options.format.makes_pictures(),
            _ => false,
        }
    }
}

/// What the tools take from a folder: PDFs and pictures.
struct ToolFiles;

impl FileFilter for ToolFiles {
    fn accepts(path: &Path) -> bool {
        PdfFiles::accepts(path)
            || path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    ["png", "jpg", "jpeg", "tif", "tiff", "bmp"]
                        .iter()
                        .any(|known| extension.eq_ignore_ascii_case(known))
                })
    }
}

/// A tab that is not a PDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Screen {
    /// The start page.
    New,
    Tools,
}

#[derive(Default)]
pub(super) struct Screens {
    pub open: Vec<Screen>,
    pub active: Option<Screen>,
    /// The PDF that was in front before.
    back: Option<DocId>,
}

impl Screens {
    pub fn title_tabs(
        &self,
        p: Palette,
    ) -> impl Iterator<Item = TitleTab<super::window::Tab>> + '_ {
        self.open.iter().map(move |&screen| {
            let (id, close, title, glyph) = match screen {
                Screen::New => ("new-tab-page", "close-new-tab", tr("new-tab"), regular::ADD),
                Screen::Tools => ("tools-tab", "close-tools-tab", tr("tools"), regular::TOOLS),
            };
            TitleTab {
                id: super::window::Tab::Screen(screen),
                element: id.into(),
                close: close.into(),
                tooltip: title.clone(),
                title,
                dirty: false,
                sign: CommandIcon::new(glyph, CommandFamily::Neutral, p),
                badges: Vec::new(),
                file: None,
                contents: None,
                rename: None,
                draggable: false,
                wrap: None,
            }
        })
    }
}

impl Workspace {
    /// The PDF one reads, or read before this screen.
    pub(super) fn document_in_front(&self) -> Option<DocId> {
        let back = self.screens.active.and(self.screens.back);
        self.active
            .or(back)
            .filter(|id| self.documents.get_id(*id).is_some())
    }

    pub(super) fn show_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        if let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) {
            let _ = tab.reader.end_space_pan();
        }
        if !self.screens.open.contains(&screen) {
            self.screens.open.push(screen);
        }
        self.screens.back = self.document_in_front();
        self.screens.active = Some(screen);
        self.active = None;
        self.compare.active = None;
        self.page_jump = None;
        self.status = None;
        cx.notify();
    }

    pub(super) fn close_screen(
        &mut self,
        screen: Screen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if screen == Screen::Tools {
            if self.tools.busy {
                return;
            }
            self.tools.close(window, cx);
        }
        let back = self.document_in_front();
        self.screens.open.retain(|open| *open != screen);
        if self.screens.active == Some(screen) {
            self.screens.active = None;
            if let Some(id) = back.or_else(|| self.documents.iter().last().map(|tab| tab.id)) {
                self.activate_document(id, cx);
            } else {
                self.screens.active = self.screens.open.last().copied();
            }
        }
        cx.notify();
    }

    /// A new tab becomes what is opened from it.
    pub(super) fn leave_new_tab(&mut self) {
        if self.screens.active == Some(Screen::New) {
            self.screens.open.retain(|open| *open != Screen::New);
            self.screens.active = None;
            self.active = self
                .screens
                .back
                .filter(|id| self.documents.get_id(*id).is_some());
        }
    }
}
