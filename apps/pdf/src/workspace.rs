//! The reader window holds the engine session and a view for each open tab.
use shell::statistics::Commands as _;
use std::{
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use fluent_bundle::FluentArgs;
use gpui_kit::{prelude::*, *};
use pdfcraft_engine::{DocId, Session};
use shell::{
    agent::{Assistants, ChatWorkspace as _, Chats},
    icons::{COLOR_FILES, COLOR_FOLDER_OPEN, COLOR_PDF, COLOR_PDF_READER, regular},
    l10n::key,
    metrics,
    palette::{CommandFamily, Palette},
    panels::{Column, SidebarSide, SidebarWidths},
    recents::Recent,
    tabs::{Item, Tabs},
    title_bar::{TitleTab, title_button},
    widgets::{ButtonLabel as _, CommandIcon, button, icon},
    workspace::{Body, Side, Top, WindowFrame, status_bar, window_palette},
};

use crate::{
    l10n::{tr, tr_args},
    reader::{Navigation, Overlays, PageCache, Reader, Zoom},
    settings::SettingsFile,
    tool::{HandTool, SelectTool, Tool},
};

mod assistant;
mod comment_tools;
mod comments;
pub(crate) use comments::{AnnotationHit, AnnotationOutline};
mod compare;
mod content;
mod diagnostics;
mod dialogs;
mod editing;
mod explorer;
mod find;
mod forms;
mod legal;
mod local_ai;
mod navigation;
mod opening;
mod organize;
mod page_jump;
mod panels;
mod picker;
mod printing;
mod reading;
mod recovery;
mod redaction;
mod ribbon;
mod searchable;
mod signing;
mod tools;
mod window;

use comments::PdfComments;
pub(crate) use compare::CompareWith;
use content::PdfContent;
use editing::{CloseTarget, PageCommand};
pub(crate) use editing::{Redo, Save, SaveAs, Undo};
pub(crate) use find::Find;
use forms::PdfForms;
use navigation::DocumentNavigation;
pub(crate) use panels::Panel;
pub(crate) use picker::{CommandPalette, QuickOpen};
use ribbon::Ribbon;
pub(crate) use ribbon::{Print, ToggleRibbon};
use signing::PdfSigning;
use tools::{Kind, Screens, Tools};
pub(crate) use tools::{NewTab, SavedTool, Screen};
use window::{WindowState, command_control};

actions!(
    pdf,
    [
        OpenFile,
        CloseTab,
        NextTab,
        PreviousTab,
        Quit,
        ZoomIn,
        ZoomOut,
        ActualSize,
        FitWidth,
        FitPage,
        RotateView,
        FindText,
        SearchFiles,
        NextMatch,
        PreviousMatch,
        CopyPdfText,
        SelectAllPdfText,
        GoToPage,
        Back,
        Forward,
        OpenFolder,
        ShowSettings,
        ShowExplorer,
        ToggleLeftSidebar,
        ToggleSidebar,
        CheckForUpdates,
        Restart
    ]
);

pub(crate) struct Document {
    pub id: DocId,
    pub path: PathBuf,
    pub title: SharedString,
    reader: Reader,
    file_bytes: Arc<Vec<u8>>,
    disk: Option<publish::FileIdentity>,
    rebase_pending: Option<u64>,
}

impl Item for Document {
    type Id = DocId;

    fn id(&self) -> DocId {
        self.id
    }
}

pub(crate) struct Workspace {
    pub documents: Tabs<Document>,
    local_ai: Option<local_ai::SelectionAction>,
    pub active: Option<DocId>,
    pub status: Option<SharedString>,
    diagnostic: Option<(SharedString, diagnostics::Diagnostic)>,
    session: Session,
    page_cache: PageCache,
    searchable: searchable::Searchable,
    tool: Tool,
    tool_locked: bool,
    history_menu: Option<(SharedString, SharedString)>,
    navigation: DocumentNavigation,
    dialogs: dialogs::Dialogs,
    screens: Screens,
    tools: Tools,
    organizer: organize::Organize,
    opening: opening::Opening,
    find: Option<Find>,
    page_jump: Option<page_jump::PageJump>,
    comments: PdfComments,
    compare: compare::CompareTabs,
    forms: PdfForms,
    signing: PdfSigning,
    content: PdfContent,
    legal: legal::PdfLegal,
    redaction_report: Option<redaction::Report>,
    closing: bool,
    focus: FocusHandle,
    agent_focus: FocusHandle,
    /// Shows a panel with the next frame, for code that has no window.
    panel_pending: Option<Panel>,
    window_state: WindowState,
    zoom_pending: Option<Zoom>,
    picker: picker::PickerState,
    recovery: recovery::Recovery,
    save_conflict: Option<editing::SaveConflict>,
    #[cfg(test)]
    test_profile: tempfile::TempDir,
    chats: Chats<assistant::Pdf>,
    this: WeakEntity<Self>,
}

impl Workspace {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        if !cx.has_global::<crate::settings::Settings>() {
            cx.set_global(crate::settings::Settings::default());
        }
        cx.default_global::<Recent<window::PdfFiles>>();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut session = Session::new();
        session.set_javascript(false);
        Assistants::initialize(cx);
        cx.observe_global::<Assistants>(|_, cx| cx.notify())
            .detach();
        for letters in shell::ribbon_keys::listen(window, cx, Self::ribbon_keys) {
            letters.detach();
        }
        cx.observe_window_activation(window, |workspace, window, cx| {
            if window.is_window_active() {
                workspace.look_for_assistants(true, cx);
                shell::account::Account::look(cx);
            }
        })
        .detach();
        let mut workspace = Self {
            documents: Tabs::default(),
            local_ai: None,
            active: None,
            status: None,
            diagnostic: None,
            session,
            page_cache: PageCache::default(),
            searchable: searchable::Searchable::default(),
            tool: Tool::default(),
            tool_locked: false,
            history_menu: None,
            navigation: DocumentNavigation::default(),
            dialogs: dialogs::Dialogs::new(cx),
            screens: Screens::default(),
            tools: Tools::default(),
            organizer: organize::Organize::default(),
            opening: opening::Opening::default(),
            find: None,
            page_jump: None,
            comments: PdfComments::default(),
            compare: compare::CompareTabs::default(),
            forms: PdfForms::default(),
            signing: PdfSigning::default(),
            content: PdfContent::default(),
            legal: legal::PdfLegal::default(),
            redaction_report: None,
            closing: false,
            focus,
            agent_focus: cx.focus_handle(),
            panel_pending: None,
            window_state: WindowState::new(cx),
            zoom_pending: None,
            picker: picker::PickerState::new(cx),
            recovery: recovery::Recovery::new(cx),
            save_conflict: None,
            #[cfg(test)]
            test_profile: tempfile::tempdir().expect("isolated test profile"),
            chats: Chats::default(),
            this: cx.weak_entity(),
        };
        workspace.start_talk(window, cx);
        workspace.follow_assistant(window, cx);
        workspace
    }

    /// Closes a tab and shows its right neighbour, or else its left one.
    pub(crate) fn close(&mut self, id: DocId, cx: &mut Context<Self>) {
        let Some(index) = self.documents.index(id) else {
            return;
        };
        self.follow_topics(cx);
        self.remove_draft(id);
        if self
            .save_conflict
            .as_ref()
            .is_some_and(|conflict| conflict.id == id)
        {
            self.save_conflict = None;
        }
        let tab = self.documents.remove(index);
        if let Some(view) = tab.reader.saved_view() {
            self.window_state.positions.insert(tab.path, view);
        }
        self.window_state.history.remove(id);
        self.session.close(id);
        self.signing.forget_owner_password(id);
        self.searchable.close(id);
        self.comments.close_document(id);
        self.forms.close_document(id);
        self.content.close_document(id);
        if self.active == Some(id) {
            self.active = self.documents.neighbor_after_close(index);
            self.page_jump = None;
            if self.active.is_none() {
                self.screens.active = self.screens.open.last().copied();
            }
        }
        cx.notify();
    }

    fn cycle(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        use window::Tab;
        let tabs: Vec<_> = self
            .documents
            .iter()
            .map(|doc| Tab::Document(doc.id))
            .chain(self.compare.ids().map(Tab::Compare))
            .chain(self.screens.open.iter().copied().map(Tab::Screen))
            .collect();
        let current = self.active_tab();
        let Some(index) = tabs.iter().position(|tab| Some(*tab) == current) else {
            return;
        };
        match tabs[(index as isize + step).rem_euclid(tabs.len() as isize) as usize] {
            Tab::Document(id) => self.activate_document(id, cx),
            Tab::Compare(id) => self.activate_comparison(id, cx),
            Tab::Screen(screen) => {
                self.show_screen(screen, cx);
                self.refresh_tool_files(window, cx);
            }
        }
    }

    fn move_tab(&mut self, dragged: DocId, target: DocId, cx: &mut Context<Self>) {
        if self.documents.move_to(dragged, target) {
            cx.notify();
        }
    }

    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr("open-pdf")),
        });
        cx.spawn_in(window, async move |workspace, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            workspace
                .update(cx, |workspace, cx| {
                    workspace.queue_open(paths, cx);
                })
                .ok();
        })
        .detach();
    }

    pub(crate) fn zoom(&mut self, zoom: Zoom, cx: &mut Context<Self>) {
        if let Some(id) = self.active
            && let Some(doc) = self.session.get(id)
            && let Some(tab) = self.documents.iter_mut().find(|tab| tab.id == id)
        {
            tab.reader.zoom(zoom, &doc.info.pages);
            cx.notify();
        }
    }

    fn rotate_view(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active
            && let Some(doc) = self.session.get(id)
            && let Some(tab) = self.documents.iter_mut().find(|tab| tab.id == id)
        {
            tab.reader.rotate_view(&doc.info.pages);
            cx.notify();
        }
    }

    pub(crate) fn focus_reader(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    pub(crate) fn focus_page(
        &mut self,
        id: DocId,
        generation: u64,
        page: usize,
        reveal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != Some(id)
            || self.window_state.settings.is_some()
            || self.window_state.ribbon == Ribbon::Organize
            || self.compare.active.is_some()
            || self.picker_open()
            || self.dialogs.open()
            || self
                .session
                .get(id)
                .is_none_or(|doc| doc.edit_generation() != generation)
        {
            return;
        }
        if reveal || self.current_page() != Some(page) {
            self.go_to(id, page, window, cx);
        } else {
            self.focus_reader(window, cx);
        }
    }

    fn navigate(&self, navigation: Navigation, cx: &mut Context<Self>) {
        if let Some(tab) = self
            .documents
            .iter()
            .find(|tab| Some(tab.id) == self.active)
        {
            tab.reader.navigate(navigation);
            cx.notify();
        }
    }

    fn select_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        if self.set_tool(tool) {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn arm_tool(&mut self, tool: Tool, lock: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.set_tool(tool);
        self.tool_locked |= lock;
        self.focus_reader(window, cx);
        cx.notify();
    }

    fn complete_tool(&mut self, keep_region: bool, cx: &mut Context<Self>) {
        if self.tool_locked {
            return;
        }
        if keep_region {
            // Certificate signing consumes this rectangle when the user confirms.
            self.tool = Tool::Select;
        } else {
            self.set_tool(Tool::Select);
        }
        cx.notify();
    }

    fn set_tool(&mut self, tool: Tool) -> bool {
        if self.tool == tool {
            return false;
        }
        self.tool = tool;
        self.tool_locked = false;
        if let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) {
            tab.reader.clear_selection();
        }
        true
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn stage_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::reader::{PageMode, TextPoint, TextSelection};

        if std::env::var("PDF_CAPTURE_MODE").as_deref() == Ok("steps") {
            return;
        }
        if std::env::var("PDF_CAPTURE_MODE").as_deref() == Ok("interaction-pass-2") {
            self.show_panel(Panel::Comments, window, cx);
            self.window_state.ribbon = Ribbon::Comment;
            return;
        }
        if std::env::var("PDF_CAPTURE_MODE").as_deref() == Ok("interaction") {
            self.show_panel(Panel::Comments, window, cx);
            self.window_state.ribbon = Ribbon::Comment;
            self.zoom_pending = Some(Zoom::FitPage);
            return;
        }
        if let Ok(scene) = std::env::var("PDF_CAPTURE_SCENE")
            && (self.stage_dialog_capture(&scene, window, cx)
                || self.stage_content_capture(&scene, window, cx)
                || self.stage_sign_capture(&scene, window, cx)
                || self.stage_form_capture(&scene, cx)
                || self.stage_legal_capture(&scene, window, cx)
                || self.stage_comment_capture(&scene, cx))
        {
            return;
        }
        match std::env::var("PDF_CAPTURE_SCENE").as_deref() {
            Ok(scene) if scene.starts_with("settings-") => {
                self.open_settings(window, cx);
                let page = ["general", "appearance", "assistants", "panels", "shortcuts"];
                let page = page.into_iter().find(|page| scene.ends_with(page));
                if let (Some(view), Some(page)) = (&mut self.window_state.settings, page) {
                    view.show(page);
                }
                return;
            }
            Ok("compare") => {
                self.stage_compare_capture(window, cx);
                return;
            }
            Ok("comment-ribbon") => {
                self.show_panel(Panel::Comments, window, cx);
                self.window_state.ribbon = Ribbon::Comment;
                self.zoom_pending = Some(Zoom::FitPage);
                return;
            }
            Ok(scene) if scene.starts_with("tab-") => {
                let index: usize = scene["tab-".len()..].parse().expect("a number");
                self.window_state.ribbon = Ribbon::ALL[index];
                return;
            }
            Ok(scene @ ("select" | "hand")) => {
                if scene == "hand" {
                    self.tool = Tool::Hand;
                }
                self.zoom_pending = Some(Zoom::FitWidth);
                return;
            }
            _ => {}
        }
        match std::env::var("PDF_CAPTURE_MODE").as_deref() {
            Ok("ocr-banner" | "ocr-progress" | "ocr-selection") => {
                self.zoom_pending = Some(Zoom::FitPage);
                return;
            }
            Ok("selection") => {
                if let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) {
                    tab.reader.select_text(TextSelection::new(
                        TextPoint { page: 0, glyph: 31 },
                        TextPoint {
                            page: 0,
                            glyph: 113,
                        },
                    ));
                    self.zoom_pending = Some(Zoom::FitWidth);
                }
                return;
            }
            Ok("agent") => {
                self.zoom_pending = Some(Zoom::FitWidth);
                self.stage_talk(window, cx);
                return;
            }
            Ok(mode @ ("find" | "find-files")) => {
                self.zoom_pending = Some(Zoom::FitWidth);
                let scope = match mode {
                    "find" => find::Scope::Here,
                    _ => find::Scope::Files,
                };
                self.open_search(Some(scope), window, cx);
                let query =
                    std::env::var("PDF_CAPTURE_QUERY").unwrap_or_else(|_| "searchable".into());
                self.search_for(query, window, cx);
                return;
            }
            Ok("two-up") => {
                if let Some(tab) = self
                    .documents
                    .iter_mut()
                    .find(|tab| Some(tab.id) == self.active)
                {
                    tab.reader.set_mode(PageMode::TwoPages);
                    self.zoom_pending = Some(Zoom::FitPage);
                }
                return;
            }
            _ => (),
        }
        self.show_panel(Panel::Comments, window, cx);
        self.window_state.ribbon = Ribbon::Comment;
        if let Some(path) = self
            .active
            .and_then(|id| self.documents.get_id(id))
            .map(|doc| doc.path.clone())
            && let Some(tree) = self.window_state.tree.as_mut()
        {
            tree.reveal(&path).expect("reveal the PDF fixture");
        }
        if let Some(id) = self.active {
            self.zoom_pending = Some(Zoom::FitWidth);
            let shape = pdfcraft_engine::Shape::Note {
                at: [40., 100.],
                icon: pdfcraft_engine::NoteIcon::Comment,
            };
            self.annotate(id, 0, shape, tr("capture-comment").to_string(), cx);
        }
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn ready_for_capture(&self) -> bool {
        if self.compare.active.is_some() {
            return self.compare.ready_for_capture();
        }
        if self.screens.active == Some(Screen::Tools) {
            return self.tools.ready_for_capture();
        }
        if self.active.is_none()
            && (self.screens.active.is_some() || std::env::args_os().len() == 1)
        {
            return true;
        }
        self.page_cache.ready_for_capture()
            && self.dialogs.ready_for_capture()
            && self.find.as_ref().is_none_or(Find::ready_for_capture)
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn benchmark_page_count(&self) -> usize {
        self.active
            .and_then(|id| self.session.get(id))
            .map_or(0, |doc| doc.info.pages.len())
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn benchmark_cache_bytes(&self) -> usize {
        self.page_cache.raster_bytes()
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn benchmark_position(&self, page: usize, fraction: f32) {
        if let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) {
            tab.reader.benchmark_position(page, fraction);
        }
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(crate) fn benchmark_rasters(&self, scale: f32) -> (bool, bool, usize) {
        self.active
            .and_then(|id| Some((self.documents.get_id(id)?, self.session.get(id)?)))
            .map_or((false, false, 0), |(tab, doc)| {
                tab.reader
                    .benchmark_rasters(&self.page_cache, &doc.info.pages, scale)
            })
    }

    fn start(&self, p: Palette, cx: &Context<Self>) -> AnyElement {
        let actions = [
            (
                "open-pdf",
                COLOR_FILES,
                Box::new(OpenFile) as Box<dyn Action>,
            ),
            ("open-folder", COLOR_FOLDER_OPEN, Box::new(OpenFolder)),
        ]
        .map(|(label, glyph, action)| {
            shell::start::tile(action, CommandIcon { glyph, ink: p.ink }, tr(label), p, cx)
        });
        let tile = |kind: Kind| {
            shell::start::low_tile(kind.action(), kind.sign(p), tr(kind.label()), p, cx)
        };
        let (tools, more) = Kind::FIRST.split_at(4);
        shell::start::start_screen(
            shell::start::Home {
                title: tr("app-name"),
                logo: include_bytes!("../icon/pdf-reader.svg"),
                rows: vec![
                    actions.into(),
                    tools.iter().copied().map(tile).collect(),
                    more.iter().copied().map(tile).collect(),
                ],
                actions: Vec::new(),
                sign: |_, p| CommandIcon::new(COLOR_PDF, CommandFamily::Red, p),
                place: &|_| None,
            },
            cx.global::<Recent<window::PdfFiles>>(),
            p,
            cx,
        )
        .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(zoom) = self.zoom_pending.take() {
            self.zoom(zoom, cx);
        }
        if let Some(panel) = self.panel_pending.take() {
            self.show_panel(panel, window, cx);
        }
        self.fit_columns(window, cx);
        let searching = self.panel_visible(Panel::Search, cx);
        if searching {
            self.init_search(window, cx);
            self.follow_search(window, cx);
        }
        self.sync_local_ai();
        self.look_for_assistants(false, cx);
        let p = window_palette(window, cx);
        self.update_history_menu(cx);
        self.page_cache.select(self.active, &self.session, window);
        let comparing = self.compare.active.is_some();
        let reader_focused = window.is_a11y_active() && self.focus.is_focused(window);
        let can_copy = self
            .active
            .and_then(|id| self.session.get(id))
            .is_some_and(|doc| doc.allows_copying());
        self.compare.prepare(window);
        self.prepare_tool_pages(window, cx);
        let comments_open = self.panel_visible(Panel::Comments, cx);
        let forms_open = self.panel_visible(Panel::Forms, cx);
        let signing_open = self.panel_visible(Panel::Sign, cx);
        self.validate_signatures(false, cx);
        let content_open = self.panel_visible(Panel::Edit, cx);
        let legal_open = self.panel_visible(Panel::Protect, cx);
        if signing_open {
            self.prepare_signing(window, cx);
        }
        let navigation_panels =
            [Panel::Thumbnails, Panel::Bookmarks].map(|panel| self.panel_visible(panel, cx));
        if comments_open {
            self.refresh_comment_quotes(cx);
        }
        let comment = self
            .active
            .and_then(|id| self.session.get(id))
            .and_then(|doc| self.comment_outline(doc));
        let note = self
            .active
            .and_then(|id| self.session.get(id))
            .and_then(|doc| self.note_editor(doc, p, cx));
        let selection_panel = self.local_ai_panel();
        let mut agent = self
            .panel_visible(Panel::Agent, cx)
            .then(|| self.agent_panel(p, window, cx));
        let mut thumbnails = navigation::Thumbnails::default();
        let crop = self.crop_request(window.scale_factor());
        let mut indicator = None;
        let mut zoom = None;
        let document = if comparing {
            self.compare.render(p, window, cx)
        } else if self.screens.active == Some(Screen::Tools) {
            let saved = self.saved_tool_names(cx);
            Some(self.tools.render(saved, p, window, cx))
        } else if let Some(id) = self.active
            && let Some(doc) = self.session.get(id)
            && let Some(tab) = self.documents.iter_mut().find(|tab| tab.id == id)
        {
            let page = tab.reader.current();
            thumbnails = self.navigation.prepare(
                doc,
                &self.session,
                window.scale_factor(),
                page,
                navigation_panels,
                cx,
            );
            let thumbnail_requests: Vec<_> = thumbnails.requests().chain(crop).collect();
            let organizing = self.window_state.ribbon == Ribbon::Organize;
            let body = if doc.info.pages.is_empty() {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(tr("no-pages"))
                    .into_any_element()
            } else if organizing {
                self.organizer
                    .prepare((id, doc.edit_generation()), page.unwrap_or(0));
                self.organizer
                    .render(
                        doc,
                        &mut self.page_cache,
                        &thumbnail_requests,
                        p,
                        window,
                        cx,
                    )
                    .into_any_element()
            } else {
                tab.reader.render(
                    doc,
                    &mut self.page_cache,
                    &thumbnail_requests,
                    Overlays {
                        palette: p,
                        find: self.find.as_ref().filter(|_| searching),
                        reader_focused,
                        area_tool: comments_open || content_open || signing_open || legal_open,
                        tool: self.tool,
                        inline_text: self.content.inline_text(doc).filter(|_| content_open),
                        image: self.content.image_outline(doc).filter(|_| content_open),
                        comment,
                        note,
                        selection_panel,
                    },
                    window,
                    cx,
                )
            };
            let mut args = FluentArgs::new();
            if organizing {
                args.set(
                    "count",
                    self.organizer.pages(doc).map_or(0, |pages| pages.len()),
                );
                indicator = Some(tr_args("organize-selected-pages", &args));
            } else {
                indicator = page.map(|page| {
                    let info = &doc.info.pages[page];
                    let count = doc.info.pages.len();
                    if info.label.is_empty() || info.label == (page + 1).to_string() {
                        page_indicator(page, count)
                    } else {
                        let mut args = FluentArgs::new();
                        args.set("label", info.label.as_str());
                        args.set("page", page + 1);
                        args.set("count", count);
                        tr_args("labelled-page-indicator", &args)
                    }
                });
                args.set("percent", tab.reader.percent());
                zoom = Some(tr_args("zoom-percent", &args));
            }
            Some(body)
        } else {
            None
        };
        let settings_error = cx
            .has_global::<SettingsFile>()
            .then(|| SettingsFile::error(cx))
            .flatten();
        let controls = Palette {
            ink: p.status_ink,
            ..p
        };
        if self.status_diagnostic().is_none() {
            self.diagnostic = None;
        }
        let details = settings_error
            .is_none()
            .then(|| self.status_diagnostic())
            .flatten()
            .and_then(|diagnostic| diagnostic.details_button("pdf-status-details", controls, cx));
        let state = settings_error.or_else(|| self.status.clone());
        let status = status_bar(p, state, cx)
            .children(details)
            .children(self.locked_pdf_button(controls, cx))
            .children(indicator.map(|indicator| {
                if zoom.is_some() {
                    self.page_control(indicator, controls, cx)
                        .into_any_element()
                } else {
                    indicator.into_any_element()
                }
            }))
            .when_some(zoom, |bar, zoom| {
                let control = |label, glyph, action| {
                    command_control(label, action, controls, cx)
                        .size(metrics::control_mini())
                        .p(Pixels::ZERO)
                        .child(icon(glyph, metrics::ICON, controls.ink))
                };
                bar.child(self.tool.controls(self.tool_locked, controls, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics::S4)
                            .ml(metrics::S8)
                            .child(control("zoom-out", regular::ZOOM_OUT, Box::new(ZoomOut)))
                            .child(
                                button("reset-zoom", controls, cx)
                                    .h(metrics::control_mini())
                                    .label_text(zoom, cx)
                                    .tooltip(tr("actual-size"))
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(Box::new(ActualSize), cx)
                                    }),
                            )
                            .child(control("zoom-in", regular::ZOOM_IN, Box::new(ZoomIn))),
                    )
            });
        let mut sidebar = |column| self.sidebar(column, &mut thumbnails, &mut agent, p, window, cx);
        let apart = sidebar(Column::Apart);
        let left = sidebar(Column::Side(SidebarSide::Left));
        let right = sidebar(Column::Side(SidebarSide::Right));
        let left = (apart.is_some() || left.is_some()).then(|| Side {
            rail: self.panel_icons(SidebarSide::Left, p, cx),
            apart,
            sidebar: left,
        });
        let body = Body {
            closed_sides: self.closed_sides(p, cx),
            top: match self.active_tab() {
                Some(window::Tab::Document(_)) => Top::Ribbon(self.ribbon(p, window, cx)),
                _ => Top::Controls(self.ribbon_ends(false, p, cx), self.page_controls(p, cx)),
            },
            above_content: {
                let existing = self
                    .open_password_bar(p, cx)
                    .or_else(|| self.scan_bar(p, cx));
                let signatures = self.signature_banner(p, cx);
                let conflict = self.save_conflict_bar(p, cx);
                let notices = self.restore_notices(p, cx);
                (!notices.is_empty()
                    || conflict.is_some()
                    || signatures.is_some()
                    || existing.is_some())
                .then(|| {
                    div()
                        .children(notices)
                        .children(conflict)
                        .children(signatures)
                        .children(existing)
                        .into_any_element()
                })
            },
            content: document.unwrap_or_else(|| self.start(p, cx)),
            beside: None,
            auxiliary_focus: None,
        };
        let root = WindowFrame {
            focus: &self.focus,
            key_context: "PdfReader",
            title: self.shared_titlebar(p, cx),
            notice: self.window_state.folder_notice.clone(),
            widths: self.sidebar_widths(window, cx),
            app: shell::title_bar::AppTitle {
                name: tr("app-name"),
                glyph: COLOR_PDF_READER,
            },
            left,
            right: right.map(|sidebar| Side {
                rail: self.panel_icons(SidebarSide::Right, p, cx),
                apart: None,
                sidebar: Some(sidebar),
            }),
            body,
            status: status.into_any_element(),
            overlay: self
                .recovery_overlay(p, cx)
                .or_else(|| self.dialog_overlay(p, window, cx))
                .or_else(|| self.picker_overlay(p, window, cx))
                .or_else(|| self.settings_overlay(p, window, cx)),
            update: Box::new(CheckForUpdates),
        }
        .render(p, window, cx)
        .on_command(
            cx.listener(|workspace, _: &OpenFile, window, cx| workspace.open_dialog(window, cx)),
        )
        .on_command(cx.listener(|workspace, _: &CloseTab, window, cx| {
            if workspace.window_state.settings.is_some() {
                shell::settings_view::SettingsWorkspace::close_settings(workspace, window, cx);
            } else if let Some(tab) = workspace.active_tab() {
                shell::workspace::Workspace::close_tab(workspace, tab, window, cx);
            }
        }))
        .on_command(
            cx.listener(|workspace, _: &NextTab, window, cx| workspace.cycle(1, window, cx)),
        )
        .on_command(
            cx.listener(|workspace, _: &PreviousTab, window, cx| workspace.cycle(-1, window, cx)),
        )
        .on_command(cx.listener(|workspace, _: &SelectTool, window, cx| {
            workspace.select_tool(Tool::Select, window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &HandTool, window, cx| {
            workspace.select_tool(Tool::Hand, window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &ZoomIn, _, cx| workspace.zoom(Zoom::In, cx)))
        .on_command(cx.listener(|workspace, _: &ZoomOut, _, cx| workspace.zoom(Zoom::Out, cx)))
        .on_command(
            cx.listener(|workspace, _: &ActualSize, _, cx| workspace.zoom(Zoom::Actual, cx)),
        )
        .on_command(
            cx.listener(|workspace, _: &FitWidth, _, cx| workspace.zoom(Zoom::FitWidth, cx)),
        )
        .on_command(cx.listener(|workspace, _: &FitPage, _, cx| workspace.zoom(Zoom::FitPage, cx)))
        .on_command(cx.listener(|workspace, _: &RotateView, _, cx| workspace.rotate_view(cx)))
        .on_command(cx.listener(|workspace, _: &FindText, window, cx| {
            workspace.open_search(Some(find::Scope::Here), window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &SearchFiles, window, cx| {
            workspace.open_search(Some(find::Scope::Files), window, cx)
        }))
        .on_command(
            cx.listener(|workspace, _: &NextMatch, window, cx| {
                workspace.find_step(true, window, cx)
            }),
        )
        .on_command(cx.listener(|workspace, _: &PreviousMatch, window, cx| {
            workspace.find_step(false, window, cx)
        }))
        .on_command(
            cx.listener(|workspace, _: &GoToPage, window, cx| workspace.open_page_jump(window, cx)),
        )
        .when(can_copy, |root| {
            root.on_command(cx.listener(|workspace, _: &CopyPdfText, window, cx| {
                if workspace.focus.is_focused(window) {
                    workspace.copy_text(cx);
                }
            }))
        })
        .on_command(cx.listener(|workspace, _: &SelectAllPdfText, window, cx| {
            if workspace.focus.is_focused(window) {
                workspace.select_all_text(cx);
            }
        }))
        .on_key_up(cx.listener(|workspace, event: &KeyUpEvent, window, cx| {
            if event.keystroke.key != "space" {
                return;
            }
            if let Some(tab) = workspace
                .active
                .and_then(|id| workspace.documents.get_id(id))
            {
                if let Some(direction) = tab.reader.end_space_pan()
                    && workspace.focus.is_focused(window)
                {
                    workspace.navigate(direction, cx);
                    window.prevent_default();
                }
                cx.notify();
            }
        }))
        .capture_key_down(cx.listener(|workspace, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key != "escape"
                || event.keystroke.modifiers != Modifiers::none()
                || workspace.picker_open()
            {
                return;
            }
            if workspace.forms.input_focused(window, cx) {
                workspace.forms.cancel_input();
            } else if !workspace.escape_comment_draft(window, cx) {
                return;
            }
            workspace.cancel_reader_gesture(window, cx);
            window.prevent_default();
            cx.stop_propagation();
        }))
        .on_key_down(
            cx.listener(move |workspace, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && event.keystroke.modifiers == Modifiers::none()
                    && legal_open
                    && !workspace.picker_open()
                    && workspace.legal.input_focused(window, cx)
                {
                    workspace.cancel_legal_draft(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape"
                    && event.keystroke.modifiers == Modifiers::none()
                    && (content_open || legal_open)
                    && !workspace.picker_open()
                    && workspace.content.input_focused(window, cx)
                {
                    workspace.cancel_content_draft(window, cx);
                    workspace.cancel_reader_gesture(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if workspace.tools_key(&event.keystroke, window, cx) {
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if workspace.active.is_none()
                    || workspace.window_state.settings.is_some()
                    || workspace.picker_open()
                    || workspace.dialogs.open()
                    || workspace
                        .window_state
                        .explorer_focus
                        .contains_focused(window, cx)
                    || (event.keystroke.modifiers != Modifiers::none()
                        && !(event.keystroke.key == "space"
                            && event.keystroke.modifiers
                                == (Modifiers {
                                    shift: true,
                                    ..Modifiers::none()
                                })))
                    || workspace.agent_focus.contains_focused(window, cx)
                    || (comments_open && workspace.comments.composer_focused(window, cx))
                    || (forms_open && workspace.forms.input_focused(window, cx))
                    || (signing_open && workspace.signing.input_focused(window, cx))
                    || (content_open && workspace.content.input_focused(window, cx))
                    || (legal_open
                        && (workspace.legal.input_focused(window, cx)
                            || workspace.content.input_focused(window, cx)))
                    || workspace.password_field_focused(window, cx)
                    || workspace
                        .find
                        .as_ref()
                        .is_some_and(|find| find.focused(window, cx))
                    || workspace
                        .page_jump
                        .as_ref()
                        .is_some_and(|jump| jump.focused(window, cx))
                {
                    return;
                }
                if event.keystroke.key == "escape" {
                    workspace.cancel_reader_gesture(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if workspace.window_state.ribbon == Ribbon::Organize {
                    if workspace.focus.is_focused(window)
                        && matches!(event.keystroke.key.as_str(), "delete" | "backspace")
                    {
                        workspace.organize(PageCommand::Delete, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    return;
                }
                if event.keystroke.modifiers == Modifiers::none()
                    && workspace.form_key(event, window, cx)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if workspace.annotation_key(&event.keystroke.key, cx) {
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                let navigation = match event.keystroke.key.as_str() {
                    "pageup" => Navigation::PageUp,
                    "pagedown" => Navigation::PageDown,
                    "left" => Navigation::Left,
                    "right" => Navigation::Right,
                    "up" => Navigation::Up,
                    "down" => Navigation::Down,
                    "space" => {
                        if let Some(tab) = workspace
                            .active
                            .and_then(|id| workspace.documents.get_id(id))
                        {
                            tab.reader.start_space_pan(event.keystroke.modifiers.shift);
                            cx.notify();
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                    "home" => Navigation::Home,
                    "end" => Navigation::End,
                    _ => return,
                };
                workspace.navigate(navigation, cx);
                window.prevent_default();
                cx.stop_propagation();
            }),
        );
        let root = Self::forms_bindings(root, cx);
        let root = Self::editing_bindings(root, cx);
        let root = Self::searchable_bindings(root, cx);
        let root = Self::window_bindings(root, cx);
        let root = Self::ribbon_bindings(root, cx);
        let root = Self::compare_bindings(root, cx);
        let root = Self::dialog_bindings(root, cx);
        let root = Self::tool_bindings(root, cx);
        Self::picker_bindings(root, cx)
            .id("pdf-workspace")
            .when(window.is_a11y_active(), |root| {
                root.role(Role::Group).aria_label(tr("app-name"))
            })
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into(),
    )
}

fn page_indicator(page: usize, total: usize) -> SharedString {
    let mut args = FluentArgs::new();
    args.set("page", page + 1);
    args.set("count", total);
    tr_args("page-indicator", &args)
}

#[cfg(test)]
pub(crate) mod tests {
    mod accessibility;
    mod interaction;

    use std::fs;

    use gpui_kit::{
        AppContext as _, Context, Entity, TestAppContext, WindowOptions, test::TestWindowExt,
    };

    use pdfcraft_engine::{Edit, Protection, Session};
    use pdfcraft_render::looks_like_pdf;

    use super::{Panel, Workspace, page_indicator, panels::tests::open_panel};

    pub(super) fn open(cx: &mut TestAppContext) -> Entity<Workspace> {
        let opened = cx.update(|cx| {
            gpui_kit::init(cx);
            Workspace::bind_form_keys(cx);
            let directory = tempfile::tempdir().unwrap();
            crate::settings::initialize(directory.path(), cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
        });
        cx.foreground_executor().block_test(opened).unwrap().1
    }

    pub(super) fn update<R>(
        cx: &mut TestAppContext,
        workspace: &Entity<Workspace>,
        apply: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R,
    ) -> R {
        cx.update(|cx| workspace.update(cx, apply))
    }

    pub(super) fn update_window<R>(
        cx: &mut TestAppContext,
        workspace: &Entity<Workspace>,
        apply: impl FnOnce(&mut Workspace, &mut gpui_kit::Window, &mut Context<Workspace>) -> R,
    ) -> R {
        cx.update_window(cx.windows()[0], |_, window, cx| {
            workspace.update(cx, |workspace, cx| apply(workspace, window, cx))
        })
        .unwrap()
    }

    fn blank() -> std::sync::Arc<Vec<u8>> {
        Session::new().create_blank(612., 792., 1).unwrap()
    }

    #[gpui_kit::test]
    fn settings_open_over_the_page_and_close_before_its_tab(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Page.pdf");
        fs::write(&path, blank().as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path, cx)
        });
        let window = cx.windows()[0];
        let state = |cx: &TestAppContext| {
            cx.read(|cx| {
                let workspace = workspace.read(cx);
                (
                    workspace.window_state.settings.is_some(),
                    workspace.documents.len(),
                )
            })
        };
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            workspace.read(cx).focus.clone().focus(window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.dispatch_action(window, super::ShowSettings);
        assert_eq!(state(cx), (true, 1));
        // Typing searches every page of the settings.
        cx.simulate_input(window, "theme");
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("settings-heading").label(),
                Some("Search results")
            );
            window.find("theme");
        })
        .unwrap();
        cx.dispatch_action(window, super::CloseTab);
        assert_eq!(state(cx), (false, 1));
        cx.dispatch_action(window, super::ShowSettings);
        cx.simulate_keystrokes(window, "escape");
        assert_eq!(state(cx), (false, 1));
        cx.dispatch_action(window, super::CloseTab);
        assert_eq!(state(cx), (false, 0));
    }

    #[gpui_kit::test]
    fn escape_returns_the_page_tool_to_select(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Page.pdf");
        fs::write(&path, blank().as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path, cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("hand-tool", cx);
        })
        .unwrap();
        update(cx, &workspace, |workspace, _| {
            assert_eq!(workspace.tool, crate::tool::Tool::Hand)
        });
        cx.simulate_keystrokes(window, "escape");
        update(cx, &workspace, |workspace, _| {
            assert_eq!(workspace.tool, crate::tool::Tool::Select)
        });
    }

    #[gpui_kit::test]
    fn organizes_selected_pages_and_reopens_the_extracted_pdf(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, test::ClickOptions};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Pages.pdf");
        let session = Session::new();
        let sources = [
            ("A.pdf".into(), session.create_blank(200., 400., 1).unwrap()),
            ("B.pdf".into(), session.create_blank(220., 420., 1).unwrap()),
            ("C.pdf".into(), session.create_blank(240., 440., 1).unwrap()),
        ];
        let original = session.combine(&sources).unwrap();
        fs::write(&path, &*original).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("pdf::OrganizeRibbon", cx);
        })
        .unwrap();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click(("organize-page", 0_usize), cx);
            window.click_with_options(
                ("organize-page", 1_usize),
                ClickOptions::new().with_modifiers(Modifiers {
                    shift: true,
                    ..Modifiers::none()
                }),
                cx,
            );
            window.render_frame(cx);
            let current = workspace.read(cx);
            let doc = current.session.get(current.active.unwrap()).unwrap();
            assert_eq!(
                current
                    .organizer
                    .pages(doc)
                    .unwrap()
                    .iter()
                    .copied()
                    .collect::<Vec<_>>(),
                [0, 1]
            );
            window.drag_to(("organize-page", 0_usize), ("organize-page", 2_usize), cx);
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let widths = |session: &Session| -> Vec<f32> {
                session
                    .get(id)
                    .unwrap()
                    .info
                    .pages
                    .iter()
                    .map(|page| page.width)
                    .collect()
            };
            assert_eq!(widths(&workspace.session), [240., 200., 220.]);
            workspace.undo_redo(false, cx);
            assert_eq!(widths(&workspace.session), [200., 220., 240.]);
            assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
            workspace.undo_redo(true, cx);
            assert_eq!(widths(&workspace.session), [240., 200., 220.]);

            let extracted = workspace.session.extract(id, &[1, 2]).unwrap();
            let mut session = Session::new();
            let new = session
                .open("Extracted.pdf", None, extracted, None)
                .unwrap();
            let pages = &session.get(new).unwrap().info.pages;
            assert_eq!([pages[0].width, pages[1].width], [200., 220.]);
            let parts = workspace
                .session
                .split(id, &pdfcraft_engine::SplitBy::PageCount(2))
                .unwrap();
            assert_eq!(
                parts
                    .iter()
                    .map(|(start, end, _)| (*start, *end))
                    .collect::<Vec<_>>(),
                [(1, 2), (3, 3)]
            );
            assert!(workspace.save(id, None, cx));
            let saved = fs::read(&path).unwrap();
            assert!(saved.starts_with(&original));
            let saved = session.open("Saved.pdf", None, saved.into(), None).unwrap();
            let pages = &session.get(saved).unwrap().info.pages;
            assert_eq!(
                [pages[0].width, pages[1].width, pages[2].width],
                [240., 200., 220.]
            );
        });
    }

    #[gpui_kit::test]
    fn opens_pdfs_as_tabs_once_and_rejects_other_files(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let contract = directory.path().join("Contract.pdf");
        fs::write(&contract, blank().as_slice()).unwrap();
        let notes = directory.path().join("Notes.pdf");
        fs::write(&notes, b"plain text").unwrap();
        let workspace = open(cx);

        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(contract.clone(), cx);
            workspace.open_path(contract.clone(), cx);
            assert_eq!(workspace.documents.len(), 1);
            assert_eq!(workspace.documents[0].title.as_ref(), "Contract.pdf");
            assert_eq!(workspace.active, Some(workspace.documents[0].id));

            workspace.open_path(notes.clone(), cx);
            assert_eq!(workspace.documents.len(), 1);
            assert_eq!(
                workspace.status.as_ref().map(AsRef::as_ref),
                Some("Notes.pdf is not a PDF.")
            );

            workspace.open_path(directory.path().join("Missing.pdf"), cx);
            let diagnostic = workspace.status_diagnostic().unwrap();
            assert_eq!(diagnostic.key, "open-error");
            assert_eq!(diagnostic.args.get("name"), Some(&"Missing.pdf".into()));
            assert_eq!(diagnostic.summary(), "Could not open Missing.pdf.");
            assert!(!diagnostic.detail().is_empty());
        });
    }

    #[gpui_kit::test]
    fn closing_a_tab_shows_its_right_neighbour_then_its_left(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let paths = ["A.pdf", "B.pdf", "C.pdf"].map(|name| {
            let path = directory.path().join(name);
            fs::write(&path, blank().as_slice()).unwrap();
            path
        });
        let workspace = open(cx);

        update(cx, &workspace, |workspace, cx| {
            for path in &paths {
                workspace.open_path(path.clone(), cx);
            }
            let ids: Vec<_> = workspace.documents.iter().map(|doc| doc.id).collect();
            workspace.active = Some(ids[1]);
            workspace.close(ids[1], cx);
            assert_eq!(workspace.active, Some(ids[2]));
            workspace.close(ids[2], cx);
            assert_eq!(workspace.active, Some(ids[0]));
            workspace.close(ids[0], cx);
            assert_eq!(workspace.active, None);
        });
    }

    #[gpui_kit::test]
    fn cycles_and_reorders_tabs(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let paths = ["A.pdf", "B.pdf"].map(|name| {
            let path = directory.path().join(name);
            fs::write(&path, blank().as_slice()).unwrap();
            path
        });
        let workspace = open(cx);

        update_window(cx, &workspace, |workspace, window, cx| {
            for path in &paths {
                workspace.open_path(path.clone(), cx);
            }
            let ids: Vec<_> = workspace.documents.iter().map(|doc| doc.id).collect();
            workspace.cycle(1, window, cx);
            assert_eq!(workspace.active, Some(ids[0]));
            workspace.cycle(-1, window, cx);
            assert_eq!(workspace.active, Some(ids[1]));
            workspace.move_tab(ids[1], ids[0], cx);
            let order: Vec<_> = workspace.documents.iter().map(|doc| doc.id).collect();
            assert_eq!(order, [ids[1], ids[0]]);
        });
    }

    #[gpui_kit::test]
    fn reader_mounts_the_disconnected_agent_sidebar(cx: &mut TestAppContext) {
        let _workspace = open(cx);
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            open_panel(Panel::Agent, window, cx);
            assert!(window.try_find("agent-disconnected").is_some());
            assert_eq!(window.find("agent-send").disabled(), Some(true));
            window.click("panel-agent", cx);
            window.render_frame(cx);
            assert!(window.try_find("agent-disconnected").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn reports_damaged_and_encrypted_pdfs(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let damaged = directory.path().join("Damaged.pdf");
        fs::write(&damaged, b"%PDF-1.7\n").unwrap();
        let encrypted = directory.path().join("Encrypted.pdf");
        let mut session = Session::new();
        let id = session.open("Encrypted.pdf", None, blank(), None).unwrap();
        session
            .apply(
                id,
                Edit::Protect(Protection {
                    open_password: Some("example".into()),
                    ..Protection::default()
                }),
            )
            .unwrap();
        fs::write(&encrypted, session.save_bytes(id).unwrap().as_slice()).unwrap();

        let workspace = open(cx);
        let expected = update(cx, &workspace, |workspace, cx| {
            workspace.open_path(damaged, cx);
            let summary = "Damaged.pdf could not be read. The PDF may be damaged.";
            assert_eq!(workspace.status.as_deref(), Some(summary));
            let diagnostic = workspace.status_diagnostic().unwrap();
            assert_eq!(diagnostic.key, "damaged-pdf");
            assert_eq!(diagnostic.args.get("name"), Some(&"Damaged.pdf".into()));
            assert!(!diagnostic.detail().is_empty());
            (summary.to_owned(), diagnostic.detail().to_owned())
        });
        cx.update_window(cx.windows()[0], |_, window, cx| {
            window.render_frame(cx);
            window.click("pdf-status-details", cx);
        })
        .unwrap();
        assert_eq!(cx.pending_prompt(), Some(expected));
        cx.simulate_prompt_answer("Close");
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(encrypted, cx);
            assert!(workspace.status_diagnostic().is_none());
            assert_eq!(
                workspace.status.as_deref(),
                Some("Encrypted.pdf requires a password to open.")
            );
            assert!(workspace.documents.is_empty());
        });
    }

    #[gpui_kit::test]
    fn opens_mixed_sizes_with_their_displayed_rotation(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Pages.pdf");
        let mut session = Session::new();
        let id = session.open("Pages.pdf", None, blank(), None).unwrap();
        session
            .apply(
                id,
                Edit::InsertBlankPage {
                    at: 1,
                    width: 300.,
                    height: 500.,
                },
            )
            .unwrap();
        session
            .apply(
                id,
                Edit::RotatePages {
                    pages: vec![1],
                    degrees: 90,
                },
            )
            .unwrap();
        fs::write(&path, session.save_bytes(id).unwrap().as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path, cx);
            let doc = workspace.session.get(workspace.active.unwrap()).unwrap();
            let dimensions: Vec<_> = doc
                .info
                .pages
                .iter()
                .map(|page| (page.width, page.height))
                .collect();
            assert_eq!(dimensions, [(612., 792.), (500., 300.)]);
        });
    }

    #[test]
    fn shows_one_based_page_number_and_total() {
        assert_eq!(page_indicator(2, 9).as_ref(), "Page 3 of 9");
    }

    #[gpui_kit::test]
    fn saves_unchanged_bytes_and_appends_page_edits(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("Original.pdf");
        let copy = directory.path().join("Copy.pdf");
        let bytes = blank();
        fs::write(&original, bytes.as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(original.clone(), cx);
            let id = workspace.active.unwrap();

            assert!(workspace.save(id, None, cx));
            assert_eq!(fs::read(&original).unwrap(), bytes.as_slice());
            assert!(workspace.save(id, Some(copy.clone()), cx));
            assert_eq!(fs::read(&copy).unwrap(), bytes.as_slice());
            assert_eq!(workspace.documents[0].path, copy);
            assert_eq!(workspace.documents[0].title.as_ref(), "Copy.pdf");

            workspace.apply_edit(
                id,
                Edit::RotatePages {
                    pages: vec![0],
                    degrees: 90,
                },
                0,
                cx,
            );
            let doc = workspace.session.get(id).unwrap();
            assert!(doc.dirty);
            assert_eq!(doc.info.pages[0].rotation, 90);

            workspace.undo_redo(false, cx);
            assert!(!workspace.session.get(id).unwrap().dirty);
            assert_eq!(workspace.session.get(id).unwrap().info.pages[0].rotation, 0);
            assert_eq!(workspace.status.as_deref(), Some("Undid Rotate page"));
            workspace.undo_redo(true, cx);
            assert_eq!(workspace.status.as_deref(), Some("Redid Rotate page"));
            assert!(workspace.save(id, None, cx));
            assert!(!workspace.session.get(id).unwrap().dirty);
            let saved = fs::read(&copy).unwrap();
            assert!(saved.len() > bytes.len());
            assert!(saved.starts_with(bytes.as_slice()));
            assert!(workspace.save(id, None, cx));
            assert_eq!(fs::read(&copy).unwrap(), saved);
            assert_eq!(fs::read(&original).unwrap(), bytes.as_slice());

            let mut reopened = Session::new();
            let saved = reopened.open("Copy.pdf", None, saved.into(), None).unwrap();
            assert_eq!(reopened.get(saved).unwrap().info.pages[0].rotation, 90);
        });
    }

    #[gpui_kit::test]
    fn inserting_moving_and_deleting_pages_each_have_an_undo_step(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Pages.pdf");
        fs::write(&path, blank().as_slice()).unwrap();
        let workspace = open(cx);
        let source = Session::new().create_blank(100., 200., 1).unwrap();
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path, cx);
            let id = workspace.active.unwrap();
            let mut previous = vec![612.];
            let widths = |workspace: &Workspace| {
                workspace
                    .session
                    .get(id)
                    .unwrap()
                    .info
                    .pages
                    .iter()
                    .map(|page| page.width)
                    .collect::<Vec<_>>()
            };
            for (edit, page, expected) in [
                (
                    Edit::InsertBlankPage {
                        at: 1,
                        width: 300.,
                        height: 500.,
                    },
                    1,
                    vec![612., 300.],
                ),
                (
                    Edit::InsertPagesFrom {
                        name: "Insert.pdf".into(),
                        bytes: source,
                        pages: None,
                        at: 2,
                        field_conflicts: Default::default(),
                    },
                    2,
                    vec![612., 300., 100.],
                ),
                (
                    Edit::MovePages {
                        pages: vec![2],
                        to: 0,
                    },
                    0,
                    vec![100., 612., 300.],
                ),
                (Edit::DeletePages { pages: vec![1] }, 1, vec![100., 300.]),
            ] {
                workspace.apply_edit(id, edit, page, cx);
                assert_eq!(widths(workspace), expected);
                workspace.undo_redo(false, cx);
                assert_eq!(widths(workspace), previous);
                workspace.undo_redo(true, cx);
                assert_eq!(widths(workspace), expected);
                previous = expected;
            }
        });
    }

    #[gpui_kit::test]
    fn dirty_close_and_quit_require_a_decision(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Draft.pdf");
        let bytes = blank();
        fs::write(&path, bytes.as_slice()).unwrap();
        let workspace = open(cx);
        let window = cx.windows()[0];
        let edit = |cx: &mut TestAppContext| {
            update(cx, &workspace, |workspace, cx| {
                workspace.open_path(path.clone(), cx);
                let id = workspace.active.unwrap();
                workspace.apply_edit(
                    id,
                    Edit::RotatePages {
                        pages: vec![0],
                        degrees: 90,
                    },
                    0,
                    cx,
                );
            });
        };
        edit(cx);
        cx.dispatch_action(window, super::CloseTab);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        cx.read(|cx| assert_eq!(workspace.read(cx).documents.len(), 1));

        cx.dispatch_action(window, super::CloseTab);
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        cx.read(|cx| assert!(workspace.read(cx).documents.is_empty()));
        let saved = fs::read(&path).unwrap();
        assert!(saved.len() > bytes.len() && saved.starts_with(bytes.as_slice()));

        edit(cx);
        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| workspace.quit(window, cx));
        })
        .unwrap();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Discard Changes");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert_eq!(fs::read(&path).unwrap(), saved);
    }

    #[gpui_kit::test]
    fn thumbnails_and_bookmarks_navigate_and_drag_reorders_pages(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Navigation.pdf");
        let mut session = Session::new();
        let id = session.open("Navigation.pdf", None, blank(), None).unwrap();
        session
            .apply(
                id,
                Edit::InsertBlankPage {
                    at: 1,
                    width: 300.,
                    height: 500.,
                },
            )
            .unwrap();
        session
            .apply(
                id,
                Edit::AddBookmark {
                    parent: vec![],
                    index: 0,
                    title: "Section two".into(),
                    page: 1,
                    left: None,
                    top: None,
                },
            )
            .unwrap();
        fs::write(&path, session.save_bytes(id).unwrap().as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path, cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Thumbnails, window, cx);
            window.render_frame(cx);
            window.render_frame(cx);
            window.click(("pdf-thumbnail", 1_usize), cx);
            window.render_frame(cx);
            assert_eq!(workspace.read(cx).current_page(), Some(1));

            window.click(("pdf-thumbnail", 0_usize), cx);
            window.render_frame(cx);
            assert_eq!(workspace.read(cx).current_page(), Some(0));
            open_panel(Panel::Bookmarks, window, cx);
            window.render_frame(cx);
            window.click(("pdf-bookmark", 0_usize), cx);
            window.render_frame(cx);
            assert_eq!(workspace.read(cx).current_page(), Some(1));

            open_panel(Panel::Thumbnails, window, cx);
            window.render_frame(cx);
            window.render_frame(cx);
            window.drag_to(("pdf-thumbnail", 1_usize), ("pdf-thumbnail", 0_usize), cx);
        })
        .unwrap();
        cx.read(|cx| {
            let workspace = workspace.read(cx);
            let doc = workspace.session.get(workspace.active.unwrap()).unwrap();
            assert!(doc.dirty);
            assert_eq!(doc.info.pages[0].width, 300.);
            assert_eq!(doc.info.pages[1].width, 612.);
        });
    }

    #[gpui_kit::test]
    fn a_rectangle_can_be_undone_redone_and_saved(cx: &mut TestAppContext) {
        use gpui_kit::{point, px};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Rectangle.pdf");
        let bytes = blank();
        fs::write(&path, bytes.as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            window.drag(
                page.origin + point(px(40.), px(50.)),
                page.origin + point(px(180.), px(68.)),
                cx,
            );
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            assert!(workspace.documents[0].reader.selection().is_some());
            workspace.add_rectangle(cx);
            assert!(workspace.documents[0].reader.selection().is_none());
            assert_eq!(
                workspace.session.get(id).unwrap().info.annotations[0].subtype,
                "Square"
            );
            workspace.undo_redo(false, cx);
            assert!(
                workspace
                    .session
                    .get(id)
                    .unwrap()
                    .info
                    .annotations
                    .is_empty()
            );
            assert_eq!(
                workspace.session.save_bytes(id).unwrap().as_slice(),
                bytes.as_slice()
            );
            workspace.undo_redo(true, cx);
            assert!(workspace.save(id, None, cx));
        });
        let saved = fs::read(&path).unwrap();
        assert!(saved.starts_with(bytes.as_slice()));
        let mut session = Session::new();
        let id = session
            .open("Rectangle.pdf", None, saved.into(), None)
            .unwrap();
        assert_eq!(
            session.get(id).unwrap().info.annotations[0].subtype,
            "Square"
        );
    }

    #[gpui_kit::test]
    fn comment_tool_draws_and_the_shared_panel_replies(cx: &mut TestAppContext) {
        use gpui_kit::{point, px};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Comments.pdf");
        let original = blank();
        fs::write(&path, &*original).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        interaction::open_comment_ribbon(cx);
        cx.update_window(window, |_, window, cx| {
            open_panel(Panel::Comments, window, cx)
        })
        .unwrap();
        interaction::choose_comment_menu(cx, "comment-shapes", "draw-oval");
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            window.drag(
                page.origin + point(px(28.), px(32.)),
                page.origin + point(px(120.), px(96.)),
                cx,
            );
            window.click("select-tool", cx);
        })
        .unwrap();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click_at(("pdf-page", 0_usize), point(px(70.), px(60.)), cx);
            window.render_frame(cx);
            assert!(window.try_find(("pdf-comment-outline", 0_usize)).is_some());
            window.click("comment-reply-button-0:0", cx);
            window.render_frame(cx);
            window
                .within("comment-select-0:0")
                .find("inline-comment-composer");
            window.input("Check the pricing here.", cx);
            window.click("comment-post", cx);
        })
        .unwrap();
        let after_reply = cx.read(|cx| {
            let workspace = workspace.read(cx);
            workspace
                .session
                .get(workspace.active.unwrap())
                .unwrap()
                .bytes
                .clone()
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("comment-resolve-0:0", cx);
            window.render_frame(cx);
            assert_eq!(window.find("comment-select-0:0").expanded(), Some(false));
            window.click("comment-select-0:0", cx);
            window.render_frame(cx);
            assert_eq!(window.find("comment-select-0:0").expanded(), Some(true));
            window.click("comment-select-0:0", cx);
            window.render_frame(cx);
            assert_eq!(window.find("comment-select-0:0").expanded(), Some(false));
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            assert_eq!(
                workspace.session.get(id).unwrap().info.annotations[2]
                    .state
                    .as_deref(),
                Some("Completed")
            );
            workspace.undo_redo(false, cx);
            let doc = workspace.session.get(id).unwrap();
            assert_eq!(doc.bytes, after_reply);
            assert_eq!(doc.info.annotations[0].subtype, "Circle");
            assert_eq!(doc.info.annotations[1].parent, Some((0, 0)));
            assert_eq!(
                doc.info.annotations[1].contents.as_deref(),
                Some("Check the pricing here.")
            );
            workspace.undo_redo(false, cx);
            assert_eq!(workspace.session.get(id).unwrap().info.annotations.len(), 1);
            workspace.undo_redo(false, cx);
            assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
            workspace.undo_redo(true, cx);
            workspace.undo_redo(true, cx);
            assert!(workspace.save(id, None, cx));
        });
        let saved = fs::read(&path).unwrap();
        assert!(saved.starts_with(&original));
        let mut session = Session::new();
        let id = session
            .open("Comments.pdf", None, saved.into(), None)
            .unwrap();
        assert_eq!(
            session.get(id).unwrap().info.annotations[1].parent,
            Some((0, 0))
        );
    }

    #[gpui_kit::test]
    fn fills_text_check_and_choice_fields_and_keeps_them_after_save(cx: &mut TestAppContext) {
        use pdfcraft_engine::NewField;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Form.pdf");
        let mut session = Session::new();
        let id = session.open("Form.pdf", None, blank(), None).unwrap();
        for (index, (name, kind)) in [
            ("Name", NewField::Text { multiline: false }),
            ("Agreement", NewField::CheckBox),
            (
                "Choice",
                NewField::Combo {
                    options: vec!["Alpha".into(), "Beta".into()],
                    editable: false,
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 650. - index as f64 * 40.;
            session
                .apply(
                    id,
                    Edit::AddField {
                        page: 0,
                        rect: [36., y, 150., y + 24.],
                        kind,
                        name: Some(name.into()),
                    },
                )
                .unwrap();
        }
        let bytes = session.save_bytes(id).unwrap();
        fs::write(&path, bytes.as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            let indices = ["Name", "Agreement", "Choice"].map(|name| {
                let workspace = workspace.read(cx);
                let doc = workspace.session.get(workspace.active.unwrap()).unwrap();
                doc.form
                    .iter()
                    .position(|field| field.name == name)
                    .unwrap()
            });
            window.render_frame(cx);
            open_panel(Panel::Forms, window, cx);
            window.render_frame(cx);
            window.click("choose-fill-form", cx);
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::FillForm);
            window.render_frame(cx);
            let doc = workspace
                .read(cx)
                .session
                .get(workspace.read(cx).active.unwrap())
                .unwrap();
            let info = &doc.info.pages[0];
            let [left, bottom, right, top] = doc.form[indices[0]].widgets[0].rect;
            let [x, y] = info.user_to_view_f64((left + right) / 2., (bottom + top) / 2.);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            window.click_at(
                ("pdf-page", 0_usize),
                gpui_kit::point(
                    page.size.width * (x as f32 / info.width),
                    page.size.height * (y as f32 / info.height),
                ),
                cx,
            );
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::Select);
            assert!(workspace.read(cx).forms.input_focused(window, cx));
            assert_eq!(
                workspace
                    .read(cx)
                    .session
                    .get(workspace.read(cx).active.unwrap())
                    .unwrap()
                    .undo_depth(),
                0
            );
            window.render_frame(cx);
            window.input("Ada Finch", cx);
            window.click("pdf-apply-field", cx);

            window.render_frame(cx);
            window.click(("pdf-form-field", indices[1]), cx);
            window.render_frame(cx);
            window.click(("pdf-field-choice", 0_usize), cx);

            window.render_frame(cx);
            window.click(("pdf-form-field", indices[2]), cx);
            window.render_frame(cx);
            window.click("pdf-field-dropdown", cx);
        })
        .unwrap();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let mut popup = window.within("popup-menu");
            let option = popup.find_by_label("Beta");
            popup.click(option.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let assert_values = |session: &Session, id| {
                let doc = session.get(id).unwrap();
                let field = |name| doc.form.iter().find(|field| field.name == name).unwrap();
                assert_eq!(field("Name").value, ["Ada Finch"]);
                assert_eq!(field("Agreement").value, ["Yes"]);
                assert_eq!(field("Choice").value, ["Beta"]);
            };
            assert_values(&workspace.session, id);
            workspace.undo_redo(false, cx);
            assert!(
                workspace
                    .session
                    .get(id)
                    .unwrap()
                    .form
                    .iter()
                    .find(|field| field.name == "Choice")
                    .unwrap()
                    .value
                    .is_empty()
            );
            workspace.undo_redo(true, cx);
            assert_values(&workspace.session, id);
            assert!(workspace.save(id, None, cx));
            let saved = fs::read(&path).unwrap();
            assert!(saved.starts_with(bytes.as_slice()));
            let mut reopened = Session::new();
            let id = reopened.open("Form.pdf", None, saved.into(), None).unwrap();
            assert_values(&reopened, id);
        });
    }

    #[gpui_kit::test]
    fn form_tab_order_controls_keyboard_filling_and_clear(cx: &mut TestAppContext) {
        use pdfcraft_engine::{NewField, TabOrder};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Form.pdf");
        let mut engine = Session::new();
        let fixture = engine.open("Form.pdf", None, blank(), None).unwrap();
        for (name, bottom) in [("Lower", 600.), ("Upper", 700.)] {
            engine
                .apply(
                    fixture,
                    Edit::AddField {
                        page: 0,
                        rect: [42., bottom, 180., bottom + 24.],
                        kind: NewField::Text { multiline: false },
                        name: Some(name.into()),
                    },
                )
                .unwrap();
        }
        let original = engine.save_bytes(fixture).unwrap();
        fs::write(&path, &*original).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Forms, window, cx);
            window.render_frame(cx);
            window.click("pdf-tab-by-row", cx);
            window.render_frame(cx);
            window.click("choose-fill-form", cx);
            window.render_frame(cx);
            window.press("tab", cx);
            window.input("First field", cx);
            window.press("tab", cx);
        })
        .unwrap();
        update(cx, &workspace, |workspace, _| {
            let doc = workspace.session.get(workspace.active.unwrap()).unwrap();
            assert_eq!(doc.tab_orders(), [TabOrder::Row]);
            assert_eq!(
                doc.form
                    .iter()
                    .find(|field| field.name == "Upper")
                    .unwrap()
                    .value,
                ["First field"]
            );
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("clear-pdf-form", cx);
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let filled = |session: &Session| {
                session
                    .get(id)
                    .unwrap()
                    .form
                    .iter()
                    .any(|field| field.value == ["First field"])
            };
            assert!(!filled(&workspace.session));
            workspace.undo_redo(false, cx);
            assert!(filled(&workspace.session));
            workspace.undo_redo(true, cx);
            assert!(workspace.save(id, None, cx));
        });
        let saved = fs::read(&path).unwrap();
        assert!(saved.starts_with(&original));
        let id = engine.open("Saved.pdf", None, saved.into(), None).unwrap();
        let doc = engine.get(id).unwrap();
        assert_eq!(doc.tab_orders(), [TabOrder::Row]);
        assert!(!doc.form.iter().any(|field| field.value == ["First field"]));
    }

    #[gpui_kit::test]
    fn drawn_signature_and_date_survive_reopening(cx: &mut TestAppContext) {
        use gpui_kit::{point, px};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Signed.pdf");
        let original = blank();
        fs::write(&path, &*original).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Sign, window, cx);
            window.render_frame(cx);
            window.click("pdf-draw-signature", cx);
            window.render_frame(cx);
            let pad = window.find("pdf-signature-pad").bounds();
            // A signature has as many strokes as it takes.
            for y in [20., 60.] {
                window.drag(
                    pad.origin + point(px(20.), px(y)),
                    pad.origin + point(px(120.), px(y + 30.)),
                    cx,
                );
                window.render_frame(cx);
            }
            window.click("pdf-place-drawn-signature", cx);
            assert_eq!(
                workspace.read(cx).tool,
                crate::tool::Tool::Signature(crate::tool::SignatureTool::Draw)
            );
            window.render_frame(cx);
            window.click_at(("pdf-page", 0_usize), point(px(37.), px(43.)), cx);
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::Select);
            window.render_frame(cx);
            window.click("pdf-sign-date", cx);
            assert_eq!(
                workspace.read(cx).tool,
                crate::tool::Tool::Signature(crate::tool::SignatureTool::Date)
            );
            window.render_frame(cx);
            window.click_at(("pdf-page", 0_usize), point(px(50.), px(98.)), cx);
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::Select);
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            assert_eq!(workspace.session.get(id).unwrap().info.annotations.len(), 2);
            workspace.undo_redo(false, cx);
            workspace.undo_redo(false, cx);
            assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
            workspace.undo_redo(true, cx);
            workspace.undo_redo(true, cx);
            assert!(workspace.save(id, None, cx));
        });
        let saved = fs::read(&path).unwrap();
        assert!(saved.starts_with(&original));
        let mut engine = Session::new();
        let id = engine.open("Signed.pdf", None, saved.into(), None).unwrap();
        let annotations = &engine.get(id).unwrap().info.annotations;
        assert_eq!(annotations[0].subtype, "Ink");
        assert_eq!(annotations[1].subtype, "FreeText");
        assert!(annotations.iter().all(|annotation| annotation.fill_sign));
    }

    #[gpui_kit::test]
    fn drags_over_text_and_copies_the_visible_selection(cx: &mut TestAppContext) {
        use gpui_kit::{point, px};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Selection.pdf");
        let bytes = Session::new()
            .create_from_text("Selection", "Read these words")
            .unwrap();
        fs::write(&path, bytes.as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path, cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            let (start, end) = workspace.update(cx, |workspace, _| {
                let id = workspace.active.unwrap();
                let document = workspace.session.get(id).unwrap();
                let mut renderer = pdfcraft_render::PageRenderer::new(
                    document.display.clone(),
                    workspace.session.render_config(id).unwrap(),
                );
                let text = renderer
                    .render(crate::reader::text_request(0))
                    .text
                    .unwrap();
                let span = text.find("these words").pop().unwrap();
                let glyph_center = |index: usize| {
                    let [x0, y0, x1, y1] = text.glyphs[index].rect;
                    let info = &document.info.pages[0];
                    page.origin
                        + point(
                            page.size.width * ((x0 + x1) / (2. * info.width)),
                            px((y0 + y1) / 2. * (96. / 72.)),
                        )
                };
                let drag = (glyph_center(span.start), glyph_center(span.end - 1));
                workspace.page_cache.set_test_text(0, text);
                drag
            });
            window.render_frame(cx);
            window.drag(start, end, cx);
            workspace.update(cx, |workspace, cx| workspace.copy_text(cx));
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("these words")
        );
    }

    #[gpui_kit::test]
    fn held_text_drag_scrolls_and_extends_across_pages(cx: &mut TestAppContext) {
        use std::time::Duration;

        use gpui_kit::{
            Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
            point, px,
        };

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Selection.pdf");
        let mut engine = Session::new();
        let page = engine
            .create_from_text("Selection", "Read these words")
            .unwrap();
        let id = engine
            .open("Selection.pdf", None, page.clone(), None)
            .unwrap();
        engine
            .apply(
                id,
                Edit::InsertPagesFrom {
                    name: "Second page".into(),
                    bytes: page,
                    pages: None,
                    at: 1,
                    field_conflicts: Default::default(),
                },
            )
            .unwrap();
        fs::write(&path, &*engine.save_bytes(id).unwrap()).unwrap();

        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path, cx)
        });
        // The icons load before the clock is moved within an update.
        cx.update_window(cx.windows()[0], |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
        let clock = cx.executor();
        cx.update_window(cx.windows()[0], |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let (id, info, text) = workspace.update(cx, |workspace, _| {
                let id = workspace.active.unwrap();
                let doc = workspace.session.get(id).unwrap();
                let mut renderer = pdfcraft_render::PageRenderer::new(
                    doc.display.clone(),
                    workspace.session.render_config(id).unwrap(),
                );
                let text = renderer
                    .render(crate::reader::text_request(0))
                    .text
                    .unwrap();
                for page in 0..2 {
                    workspace.page_cache.set_test_text(page, text.clone());
                }
                (id, doc.info.pages[0].clone(), text)
            });
            window.render_frame(cx);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            let viewport = window.find(("pdf-scroll", id.0)).bounds();
            let [x0, y0, x1, y1] = text.glyphs[0].rect;
            let start = page.origin
                + point(
                    page.size.width * ((x0 + x1) / (2. * info.width)),
                    page.size.height * ((y0 + y1) / (2. * info.height)),
                );
            let edge = point(start.x, viewport.bottom() - px(2.));
            window.simulate_mouse_move(start, cx);
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: start,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: edge,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::none(),
                }),
                cx,
            );

            for _ in 0..120 {
                // Advance the frame clock without moving the pointer again.
                clock.advance_clock(Duration::from_millis(16));
                window.simulate_next_frame(cx);
                window.render_frame(cx);
                if workspace
                    .read(cx)
                    .active_text_selection()
                    .is_some_and(|(_, range)| range.pages() == (0..=1))
                {
                    break;
                }
            }
            let selection = workspace.read(cx).active_text_selection().unwrap();
            assert_eq!(selection.1.pages(), 0..=1);
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: edge,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                }),
                cx,
            );
            window.render_frame(cx);
            let second = window.find(("pdf-page", 1_usize)).bounds();
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(window.find(("pdf-page", 1_usize)).bounds(), second);
            assert_eq!(workspace.read(cx).active_text_selection(), Some(selection));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn opens_pdfs_on_the_worker_in_request_order_and_rotates_only_the_view(
        cx: &mut TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let one = directory.path().join("One.pdf");
        let two = directory.path().join("Two.pdf");
        let bytes = blank();
        fs::write(&one, bytes.as_slice()).unwrap();
        fs::write(&two, bytes.as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.queue_open([one.clone(), two.clone(), one.clone()], cx);
            assert!(workspace.documents.is_empty());
        });
        cx.run_until_parked();
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let initial = window.find(("pdf-page", 0_usize)).bounds().size;
            workspace.update(cx, |workspace, cx| {
                assert_eq!(workspace.documents.len(), 2);
                assert_eq!(workspace.documents[0].path, one);
                assert_eq!(workspace.documents[1].path, two);
                assert_eq!(workspace.active, Some(workspace.documents[0].id));
                workspace.rotate_view(cx);
                let id = workspace.active.unwrap();
                assert!(!workspace.session.get(id).unwrap().dirty);
                assert_eq!(workspace.session.save_bytes(id).unwrap(), bytes);
            });
            window.render_frame(cx);
            let rotated = window.find(("pdf-page", 0_usize)).bounds().size;
            assert_eq!(rotated.width, initial.height);
            assert_eq!(rotated.height, initial.width);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn resolves_an_internal_link_and_preserves_back_forward_and_reopen(cx: &mut TestAppContext) {
        use pdfcraft_engine::{LinkAction, LinkZoom};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Navigation.pdf");
        let mut source = Session::new();
        let bytes = source.create_blank(612., 792., 3).unwrap();
        let id = source.open("Navigation.pdf", None, bytes, None).unwrap();
        source
            .apply(
                id,
                Edit::AddLink {
                    page: 0,
                    rect: [36., 696., 180., 756.],
                    action: LinkAction::Page {
                        page: 2,
                        zoom: LinkZoom::FitPage,
                    },
                    style: Default::default(),
                },
            )
            .unwrap();
        fs::write(&path, source.save_bytes(id).unwrap().as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            interaction::settle_page_text(&workspace, cx);
            window.render_frame(cx);
            let original_width = window.find(("pdf-page", 0_usize)).bounds().size.width;
            window.click_at(
                ("pdf-page", 0_usize),
                gpui_kit::point(gpui_kit::px(80.), gpui_kit::px(72.)),
                cx,
            );
            window.render_frame(cx);
            let destination_width = window.find(("pdf-page", 2_usize)).bounds().size.width;
            assert_ne!(original_width, destination_width);
            workspace.update(cx, |workspace, cx| {
                assert_eq!(workspace.current_page(), Some(2));
                workspace.history_step(false, cx);
                assert_eq!(workspace.current_page(), Some(0));
            });
            window.render_frame(cx);
            assert_eq!(
                window.find(("pdf-page", 0_usize)).bounds().size.width,
                original_width
            );
            workspace.update(cx, |workspace, cx| {
                workspace.history_step(true, cx);
                assert_eq!(workspace.current_page(), Some(2));
            });
            window.render_frame(cx);
            assert_eq!(
                window.find(("pdf-page", 2_usize)).bounds().size.width,
                destination_width
            );
            workspace.update(cx, |workspace, cx| {
                workspace.close(workspace.active.unwrap(), cx);
                workspace.open_path(path, cx);
            });
            window.render_frame(cx);
            window.render_frame(cx);
            assert_eq!(workspace.read(cx).current_page(), Some(2));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn edits_the_pdf_text_block_at_the_clicked_position(cx: &mut TestAppContext) {
        use gpui_kit::{point, px};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Paragraph.pdf");
        let bytes = Session::new()
            .create_from_text("Paragraph", "Original phrase")
            .unwrap();
        fs::write(&path, bytes.as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Edit, window, cx);
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("pdf-select-text", cx);
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::EditText);
            window.render_frame(cx);
            let workspace_ref = workspace.read(cx);
            let doc = workspace_ref
                .session
                .get(workspace_ref.active.unwrap())
                .unwrap();
            let block = doc
                .text_blocks(0)
                .into_iter()
                .find(|block| block.text == "Original phrase")
                .unwrap();
            let [x0, y0, x1, y1] = block.rect;
            let info = &doc.info.pages[0];
            let [x, y] = info.user_to_view_f64((x0 + x1) / 2., (y0 + y1) / 2.);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            window.click_at(
                ("pdf-page", 0_usize),
                point(
                    px(x as f32 * f32::from(page.size.width) / info.width),
                    px(y as f32 * f32::from(page.size.height) / info.height),
                ),
                cx,
            );
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::Select);
            assert!(workspace.read(cx).content.input_focused(window, cx));
            let select_all = if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            };
            window.press(select_all, cx);
            window.input("Revised phrase", cx);
            window.click("pdf-apply-text", cx);
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let contains = |session: &Session, id, text| {
                session
                    .get(id)
                    .unwrap()
                    .text_blocks(0)
                    .into_iter()
                    .any(|block| block.text == text)
            };
            assert!(contains(&workspace.session, id, "Revised phrase"));
            assert!(!contains(&workspace.session, id, "Original phrase"));
            workspace.undo_redo(false, cx);
            assert!(contains(&workspace.session, id, "Original phrase"));
            workspace.undo_redo(true, cx);
            assert!(contains(&workspace.session, id, "Revised phrase"));
            assert!(workspace.save(id, None, cx));
            let saved = fs::read(&path).unwrap();
            assert!(saved.starts_with(bytes.as_slice()));
            let mut session = Session::new();
            let id = session
                .open("Paragraph.pdf", None, saved.into(), None)
                .unwrap();
            assert!(contains(&session, id, "Revised phrase"));
        });
    }

    #[gpui_kit::test]
    fn adds_styled_page_text_then_replaces_it_in_one_undo_step(cx: &mut TestAppContext) {
        use gpui_kit::{point, px};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Content.pdf");
        let original = blank();
        fs::write(&path, &*original).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Edit, window, cx);
            window.render_frame(cx);
            window.click("pdf-add-text", cx);
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::AddText);
            window.render_frame(cx);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            window.drag(
                page.origin + point(px(48.), px(56.)),
                page.origin + point(px(210.), px(96.)),
                cx,
            );
            window.render_frame(cx);
            assert!(window.try_find(("pdf-inline-editor", 0_usize)).is_some());
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::Select);
            window.input("Contract", cx);
            window.click("Times", cx);
            window.click("Bold", cx);
            window.click("pdf-text-size", cx);
            window.press("up", cx);
            window.click("pdf-apply-text", cx);
            window.render_frame(cx);
            window.click("start-replace-text", cx);
            window.render_frame(cx);
            window.input("Contract", cx);
            window.click("pdf-replace-text", cx);
            window.input("Agreement", cx);
            window.click("replace-all-text", cx);
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let text = |session: &Session| session.get(id).unwrap().text_blocks(0);
            let blocks = text(&workspace.session);
            assert_eq!(blocks[0].editor_text, "Agreement");
            assert_eq!(blocks[0].base_font, "Times-Bold");
            assert_eq!(blocks[0].size, 13.);
            workspace.undo_redo(false, cx);
            assert_eq!(text(&workspace.session)[0].editor_text, "Contract");
            workspace.undo_redo(false, cx);
            assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
            workspace.undo_redo(true, cx);
            workspace.undo_redo(true, cx);
            assert!(workspace.save(id, None, cx));
        });
        let saved = fs::read(&path).unwrap();
        assert!(saved.starts_with(&original));
        let mut session = Session::new();
        let id = session
            .open("Content.pdf", None, saved.into(), None)
            .unwrap();
        assert_eq!(
            session.get(id).unwrap().text_blocks(0)[0].editor_text,
            "Agreement"
        );
    }

    #[gpui_kit::test]
    fn image_gestures_move_and_resize_then_save_the_pdf(cx: &mut TestAppContext) {
        use gpui_kit::{point, px};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Image.pdf");
        let mut engine = Session::new();
        let fixture = engine
            .open(
                "Image.pdf",
                None,
                engine.create_blank(612., 200., 1).unwrap(),
                None,
            )
            .unwrap();
        let png = include_bytes!("../tests/fixtures/picture.png");
        engine
            .apply(
                fixture,
                Edit::AddImage {
                    page: 0,
                    rect: Some([24., 24., 220., 180.]),
                    name: "Fixture.png".into(),
                    bytes: std::sync::Arc::new(png.to_vec()),
                },
            )
            .unwrap();
        let original = engine.save_bytes(fixture).unwrap();
        fs::write(&path, &*original).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Edit, window, cx);
            window.render_frame(cx);
            window.click("edit-image-tool", cx);
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::EditImage);
            window.render_frame(cx);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            window.drag(
                page.origin + point(px(120.), px(114.)),
                page.origin + point(px(152.), px(140.)),
                cx,
            );
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::Select);
            window.render_frame(cx);
            window.click("resize-image-tool", cx);
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::ResizeImage);
            window.render_frame(cx);
            window.drag(
                page.origin + point(px(66.), px(76.)),
                page.origin + point(px(218.), px(185.)),
                cx,
            );
            assert_eq!(workspace.read(cx).tool, crate::tool::Tool::Select);
        })
        .unwrap();
        let resized = update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let frame = |session: &Session| session.get(id).unwrap().page_images(0)[0].rect;
            let resized = frame(&workspace.session);
            workspace.undo_redo(false, cx);
            let moved = frame(&workspace.session);
            assert_ne!(resized, moved);
            workspace.undo_redo(false, cx);
            assert_eq!(
                frame(&workspace.session),
                engine.get(fixture).unwrap().page_images(0)[0].rect
            );
            assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
            workspace.undo_redo(true, cx);
            workspace.undo_redo(true, cx);
            assert!(workspace.save(id, None, cx));
            resized
        });
        let saved = fs::read(&path).unwrap();
        assert!(saved.starts_with(&original));
        let id = engine.open("Saved.pdf", None, saved.into(), None).unwrap();
        assert_eq!(engine.get(id).unwrap().page_images(0)[0].rect, resized);
    }

    #[gpui_kit::test]
    fn legal_panel_writes_properties_headers_watermarks_and_audits_marks(cx: &mut TestAppContext) {
        use gpui_kit::{point, px};
        use pdfcraft_engine::MarkKind;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Exhibit.pdf");
        let original = blank();
        fs::write(&path, &*original).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Protect, window, cx);
            window.render_frame(cx);
            window.click("pdf-document-properties", cx);
            window.render_frame(cx);
            window.input("Exhibit A", cx);
            window.click("pdf-apply-legal", cx);
            window.render_frame(cx);
            window.click("pdf-add-header-footer", cx);
            window.render_frame(cx);
            window.input("Case 123", cx);
            window.click("pdf-apply-legal", cx);
            window.render_frame(cx);
            window.click("pdf-add-watermark", cx);
            window.render_frame(cx);
            window.input("DRAFT", cx);
            window.click("pdf-apply-legal", cx);
            window.render_frame(cx);
            window.click("pdf-mark-redaction", cx);
            window.render_frame(cx);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            window.drag(
                page.origin + point(px(34.), px(47.)),
                page.origin + point(px(180.), px(93.)),
                cx,
            );
            window.render_frame(cx);
            window.click("pdf-audit-redactions", cx);
            window.render_frame(cx);
            assert!(window.try_find(("pdf-audit-finding", 0_usize)).is_some());
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let doc = workspace.session.get(id).unwrap();
            let findings = doc.audit_redactions().unwrap();
            assert_eq!(
                findings.into_iter().next().unwrap().kind.id(),
                "unapplied-mark"
            );
            workspace.undo_redo(false, cx);
            assert!(
                workspace
                    .session
                    .get(id)
                    .unwrap()
                    .audit_redactions()
                    .unwrap()
                    .is_empty()
            );
            workspace.undo_redo(true, cx);
            assert!(workspace.save(id, None, cx));
        });
        let saved = fs::read(&path).unwrap();
        assert!(saved.starts_with(&original));
        let mut engine = Session::new();
        let id = engine
            .open("Exhibit.pdf", None, saved.into(), None)
            .unwrap();
        let doc = engine.get(id).unwrap();
        assert_eq!(doc.info_value("Title").as_deref(), Some("Exhibit A"));
        assert_eq!(
            doc.newest_header_footer(0).flatten().unwrap().text[0],
            "Case 123"
        );
        assert!(doc.marks().contains(&MarkKind::Watermark));
        assert_eq!(doc.redaction_marks(), 1);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("pdf-remove-header-footer", cx);
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let marks = |workspace: &Workspace| workspace.session.get(id).unwrap().marks().to_vec();
            assert!(!marks(workspace).contains(&MarkKind::HeaderFooter));
            assert!(marks(workspace).contains(&MarkKind::Watermark));
            workspace.undo_redo(false, cx);
            assert!(marks(workspace).contains(&MarkKind::HeaderFooter));
        });
    }

    #[gpui_kit::test]
    fn password_protection_rewrites_and_the_reader_reopens_the_encrypted_pdf(
        cx: &mut TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Private.pdf");
        let original = blank();
        fs::write(&path, &*original).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Protect, window, cx);
            window.render_frame(cx);
            window.click("pdf-set-passwords", cx);
            window.render_frame(cx);
            window.input("sample password only", cx);
            window.click("pdf-apply-legal", cx);
        })
        .unwrap();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            assert!(
                workspace
                    .session
                    .get(id)
                    .unwrap()
                    .security_summary()
                    .unwrap()
                    .pending
            );
            workspace.undo_redo(false, cx);
            assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
            workspace.undo_redo(true, cx);
            assert!(workspace.save(id, None, cx));
            workspace.close(id, cx);
            workspace.open_path(path.clone(), cx);
            assert!(workspace.documents.is_empty());
        });
        let protected = fs::read(&path).unwrap();
        assert!(!protected.starts_with(&original));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("pdf-open-locked", cx);
            window.render_frame(cx);
            window.input("sample password only", cx);
            window.click("submit-locked-pdf", cx);
        })
        .unwrap();
        cx.run_until_parked();
        update(cx, &workspace, |workspace, _| {
            let doc = workspace.session.get(workspace.active.unwrap()).unwrap();
            assert!(doc.info.encrypted);
            assert!(!doc.dirty);
        });
    }

    #[gpui_kit::test]
    fn text_redaction_marks_only_the_selected_glyphs(cx: &mut TestAppContext) {
        use crate::reader::{TextPoint, TextSelection, text_request};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Selection.pdf");
        let original = Session::new()
            .create_from_text("Selection", "Private Public")
            .unwrap();
        fs::write(&path, &*original).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path, cx);
            let id = workspace.active.unwrap();
            let doc = workspace.session.get(id).unwrap();
            let mut renderer = pdfcraft_render::PageRenderer::new(
                doc.display.clone(),
                workspace.session.render_config(id).unwrap(),
            );
            let text = renderer.render(text_request(0)).text.unwrap();
            let range = text
                .find_opts_limited("Private", true, true, 1)
                .pop()
                .unwrap();
            workspace
                .documents
                .get_id(id)
                .unwrap()
                .reader
                .select_text(TextSelection::new(
                    TextPoint {
                        page: 0,
                        glyph: range.start,
                    },
                    TextPoint {
                        page: 0,
                        glyph: range.end - 1,
                    },
                ));
        });
        cx.update_window(cx.windows()[0], |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Protect, window, cx);
            window.render_frame(cx);
            window.click("pdf-mark-selected-text", cx);
        })
        .unwrap();
        cx.run_until_parked();
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            assert_eq!(workspace.session.get(id).unwrap().redaction_marks(), 1);
            assert!(workspace.apply_edit(id, Edit::ApplyRedactions { pages: None }, 0, cx));
            let text: String = workspace
                .session
                .get(id)
                .unwrap()
                .text_blocks(0)
                .into_iter()
                .map(|block| block.text)
                .collect();
            assert!(!text.contains("Private"));
            assert!(text.contains("Public"));
        });
    }

    #[gpui_kit::test]
    fn applying_redactions_removes_the_covered_text_and_previous_revisions(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{point, px};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Draft.pdf");
        let copy = directory.path().join("Redacted.pdf");
        let secret = "Sensitive phrase";
        let bytes = Session::new().create_from_text("Draft", secret).unwrap();
        fs::write(&path, bytes.as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Edit, window, cx);
            window.render_frame(cx);
            window.render_frame(cx);
            let workspace_ref = workspace.read(cx);
            let doc = workspace_ref
                .session
                .get(workspace_ref.active.unwrap())
                .unwrap();
            let block = doc
                .text_blocks(0)
                .into_iter()
                .find(|block| block.text == secret)
                .unwrap();
            let [x0, y0, x1, y1] = block.rect;
            let info = &doc.info.pages[0];
            let [x0, y0] = info.user_to_view_f64(x0, y0);
            let [x1, y1] = info.user_to_view_f64(x1, y1);
            let page = window.find(("pdf-page", 0_usize)).bounds();
            let position = |x: f64, y: f64| {
                page.origin
                    + point(
                        px(x as f32 * f32::from(page.size.width) / info.width),
                        px(y as f32 * f32::from(page.size.height) / info.height),
                    )
            };
            window.drag(
                position(x0.min(x1) - 2., y0.min(y1) - 2.),
                position(x0.max(x1) + 2., y0.max(y1) + 2.),
                cx,
            );
            window.click("pdf-mark-redaction", cx);
        })
        .unwrap();
        let contains = |doc: &pdfcraft_engine::Document| {
            doc.text_blocks(0)
                .into_iter()
                .any(|block| block.text.contains(secret))
        };
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let doc = workspace.session.get(id).unwrap();
            assert_eq!(doc.redaction_marks(), 1);
            assert!(contains(doc));
            assert!(workspace.save(id, None, cx));
        });
        let marked_file = fs::read(&path).unwrap();
        assert!(marked_file.starts_with(bytes.as_slice()));

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("pdf-apply-redactions", cx);
        })
        .unwrap();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Apply and save copy");
        cx.run_until_parked();
        cx.simulate_new_path_selection(|_| Some(copy.clone()));
        cx.run_until_parked();

        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let doc = workspace.session.get(id).unwrap();
            assert_eq!(doc.redaction_marks(), 0);
            assert!(!contains(doc));
            let source = workspace
                .documents
                .iter()
                .find(|tab| tab.path == path)
                .unwrap()
                .id;
            assert_ne!(source, id);
            assert!(workspace.redaction_report.is_some());
            workspace.activate_document(source, cx);
            assert_eq!(workspace.session.get(source).unwrap().redaction_marks(), 1);
            assert!(contains(workspace.session.get(source).unwrap()));
            workspace.undo_redo(false, cx);
            assert_eq!(workspace.session.get(source).unwrap().redaction_marks(), 0);
            assert!(contains(workspace.session.get(source).unwrap()));
            workspace.undo_redo(true, cx);
            assert_eq!(workspace.session.get(source).unwrap().redaction_marks(), 1);
        });
        assert_eq!(fs::read(&path).unwrap(), marked_file);
        let saved = fs::read(&copy).unwrap();
        assert!(!saved.starts_with(bytes.as_slice()));
        assert!(
            !saved
                .windows(secret.len())
                .any(|part| part == secret.as_bytes())
        );
        let mut session = Session::new();
        let id = session.open("Draft.pdf", None, saved.into(), None).unwrap();
        let doc = session.get(id).unwrap();
        assert_eq!(doc.revision_ends().len(), 1);
        assert_eq!(doc.redaction_marks(), 0);
        assert!(!contains(doc));
    }

    #[gpui_kit::test]
    fn adds_sequential_bates_numbers_to_each_page_and_saves_them(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Exhibit.pdf");
        let bytes = Session::new().create_blank(612., 792., 2).unwrap();
        fs::write(&path, bytes.as_slice()).unwrap();
        let workspace = open(cx);
        update(cx, &workspace, |workspace, cx| {
            workspace.open_path(path.clone(), cx)
        });
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            open_panel(Panel::Edit, window, cx);
            window.render_frame(cx);
            window.click("pdf-bates-numbering", cx);
            window.render_frame(cx);
            let select_all = if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            };
            window.click("pdf-bates-start", cx);
            window.press(select_all, cx);
            window.input("123", cx);
            window.click("pdf-bates-prefix", cx);
            window.input("EX-", cx);
            window.click("pdf-bates-suffix", cx);
            window.input("-A", cx);
            window.click("pdf-apply-bates", cx);
        })
        .unwrap();

        let numbered = |doc: &pdfcraft_engine::Document| {
            for (page, number) in [(0, "EX-000123-A"), (1, "EX-000124-A")] {
                assert!(
                    doc.text_blocks(page)
                        .iter()
                        .any(|block| block.text == number)
                );
            }
        };
        update(cx, &workspace, |workspace, cx| {
            let id = workspace.active.unwrap();
            let doc = workspace.session.get(id).unwrap();
            assert_eq!(doc.header_footers()[0].pages, [0, 1]);
            numbered(doc);
            workspace.undo_redo(false, cx);
            let doc = workspace.session.get(id).unwrap();
            assert!(doc.header_footers().is_empty());
            assert!(doc.text_blocks(0).is_empty());
            workspace.undo_redo(true, cx);
            numbered(workspace.session.get(id).unwrap());
            assert!(workspace.save(id, None, cx));
        });
        let saved = fs::read(&path).unwrap();
        assert!(saved.starts_with(bytes.as_slice()));
        let mut session = Session::new();
        let id = session
            .open("Exhibit.pdf", None, saved.into(), None)
            .unwrap();
        numbered(session.get(id).unwrap());
    }

    #[test]
    fn finds_the_pdf_marker_in_the_first_kilobyte() {
        assert!(looks_like_pdf(b"%PDF-1.7"));
        assert!(looks_like_pdf(b"\xef\xbb\xbfjunk %PDF-2.0"));
        assert!(!looks_like_pdf(b"%PS-Adobe-3.0"));
    }
}
