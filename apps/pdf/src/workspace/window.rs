use std::{cell::Cell, collections::BTreeSet, io, time::Duration};

use serde::{Deserialize, Serialize};
use shell::{
    explorer::{FileFilter, FileTree},
    navigation::{History, Visit},
    panels::{Column, Fitted, arrangement::panels_page},
    restart::{Installation, Update},
    session::{self, End, Folder, SessionWorkspace},
    settings_view::{self, SettingsView, SettingsWorkspace, Shortcut},
    updates,
    workspace::{self as frame, WindowTabs},
};

use super::*;
use crate::settings::Settings;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Document(DocId),
    Compare(usize),
    Screen(Screen),
}

pub(crate) struct PdfFiles;

impl FileFilter for PdfFiles {
    fn accepts(path: &Path) -> bool {
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PdfVisit {
    pub id: DocId,
    position: crate::reader::ReadPosition,
    zoom: crate::reader::ReadZoom,
}

impl Visit for PdfVisit {
    type Tab = DocId;

    fn tab(&self) -> DocId {
        self.id
    }

    fn same_view(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

type Positions = std::collections::BTreeMap<PathBuf, crate::reader::SavedView>;

#[derive(Default, Deserialize, PartialEq, Serialize)]
pub(crate) struct SessionSnapshot {
    folder: Option<Folder>,
    tabs: Vec<PathBuf>,
    active: Option<usize>,
    positions: Positions,
}

pub(super) struct WindowState {
    pub directory: Option<PathBuf>,
    pub tree: Option<FileTree<PdfFiles>>,
    pub folder_notice: Option<SharedString>,
    pub checkpoints: session::Persistence<SessionSnapshot>,
    pub history: History<PdfVisit>,
    pub positions: Positions,
    pub restore_order: Vec<PathBuf>,
    pub failed_opens: std::collections::BTreeMap<PathBuf, SharedString>,
    pub publish_notices: Vec<SharedString>,
    pub sidebar_resize: Option<(Column, u16)>,
    /// Whether the window has no room for every open column.
    pub crowded: bool,
    /// Whether the panel with a column of its own was the last one asked for,
    /// where there is room for only one of a side.
    pub apart_last: bool,
    pub settings: Option<SettingsView>,
    pub explorer_focus: FocusHandle,
    pub explorer_scroll: ScrollHandle,
    pub explorer_selection: Option<PathBuf>,
    /// More files, selected with Command or Shift for the tools.
    pub explorer_picks: BTreeSet<PathBuf>,
    pub ribbon: Ribbon,
    pub ribbon_hover: Option<usize>,
    pub ribbon_fit: Rc<Cell<usize>>,
    pub update: Option<Update>,
}

impl WindowState {
    pub fn new(cx: &App) -> Self {
        Self {
            directory: None,
            tree: None,
            folder_notice: None,
            checkpoints: session::Persistence::default(),
            history: History::default(),
            positions: Positions::new(),
            restore_order: Vec::new(),
            failed_opens: Default::default(),
            publish_notices: Vec::new(),
            sidebar_resize: None,
            crowded: false,
            apart_last: false,
            settings: None,
            explorer_focus: cx.focus_handle().tab_stop(true),
            explorer_scroll: ScrollHandle::new(),
            explorer_selection: None,
            explorer_picks: BTreeSet::new(),
            ribbon: Ribbon::Home,
            ribbon_hover: None,
            ribbon_fit: Rc::new(Cell::new(usize::MAX)),
            update: None,
        }
    }

    fn widths(&self, cx: &App) -> SidebarWidths {
        let mut widths = cx.global::<Settings>().sidebar_widths;
        if let Some((column, width)) = self.sidebar_resize {
            widths.set(column, width);
        }
        widths
    }
}

impl Workspace {
    pub(crate) fn restore_workspace(
        &mut self,
        directory: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        Recent::<PdfFiles>::initialize(&directory, cx);
        self.window_state.directory = Some(directory.clone());
        self.watch_keymap(cx);
        session::watch(self, cx);
        let path = self.session_path();
        match session::load::<SessionSnapshot>(&path) {
            Ok(Some(saved)) => {
                if let Some(folder) = &saved.folder {
                    match FileTree::new(folder.root.clone()) {
                        Ok(mut tree) => {
                            tree.restore_expanded_folders(&folder.expanded);
                            self.window_state.tree = Some(tree);
                        }
                        Err(error) => {
                            self.report_path_error(&folder.root, error);
                            self.window_state.folder_notice = self.status.take();
                        }
                    }
                }
                self.window_state.positions.clone_from(&saved.positions);
                self.restore_publishes(&directory);
                self.window_state.restore_order.clone_from(&saved.tabs);
                for path in &saved.tabs {
                    self.open_path(path.clone(), cx);
                }
                if let Some(path) = saved.active.and_then(|index| saved.tabs.get(index))
                    && let Some(id) = self
                        .documents
                        .iter()
                        .find(|doc| &doc.path == path)
                        .map(|doc| doc.id)
                {
                    self.activate_document(id, cx);
                }
                self.window_state.checkpoints.accept(saved);
            }
            Ok(None) => self.restore_publishes(&directory),
            Err(error) => {
                self.report_path_error(&path, error);
                self.restore_publishes(&directory);
            }
        }
        if let Some(installation) = Installation::running() {
            self.watch_for_update(installation, window, cx);
        }
    }

    pub(super) fn restore_index(&self, path: &Path) -> usize {
        self.session_tabs()
            .iter()
            .take_while(|tab| tab.as_path() != path)
            .filter(|tab| !self.window_state.failed_opens.contains_key(*tab))
            .count()
    }

    fn session_tabs(&self) -> Vec<PathBuf> {
        let mut open = self.documents.iter().map(|doc| doc.path.clone());
        let mut tabs = Vec::new();
        for path in &self.window_state.restore_order {
            if self.window_state.failed_opens.contains_key(path) {
                tabs.push(path.clone());
            } else if self.documents.iter().any(|doc| &doc.path == path)
                && let Some(path) = open.next()
            {
                tabs.push(path);
            }
        }
        tabs.extend(open);
        tabs
    }

    pub(super) fn restore_notices(&self, p: Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let notice = || shell::widgets::banner(p);
        let mut notices: Vec<_> = self
            .window_state
            .failed_opens
            .iter()
            .enumerate()
            .map(|(index, (path, message))| {
                let retry = path.clone();
                let forget = path.clone();
                notice()
                    .child(message.clone())
                    .child(
                        button(("retry-restore", index), p, cx)
                            .label_text(tr("retry-restore"), cx)
                            .on_click(cx.listener(move |workspace, _, window, cx| {
                                workspace.retry_restore(&retry, window, cx);
                            })),
                    )
                    .child(
                        button(("forget-restore", index), p, cx)
                            .label_text(tr("forget-restore"), cx)
                            .on_click(cx.listener(move |workspace, _, _, cx| {
                                workspace.forget_restore(&forget);
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            })
            .collect();
        notices.extend(
            self.window_state
                .publish_notices
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, message)| {
                    notice()
                        .child(message)
                        .child(
                            button(("dismiss-publish-notice", index), p, cx)
                                .label_text(tr("dismiss-notice"), cx)
                                .on_click(cx.listener(move |workspace, _, _, cx| {
                                    workspace.window_state.publish_notices.remove(index);
                                    cx.notify();
                                })),
                        )
                        .into_any_element()
                }),
        );
        notices
    }

    fn watch_keymap(&mut self, cx: &mut Context<Self>) {
        use shell::{fs::read_optional, keymap::Keymaps};

        let Some(path) = self.keymap_path() else {
            return;
        };
        let base = cx.key_bindings().borrow().bindings().cloned().collect();
        let mut keys = Keymaps::new(base, "PdfReader", |name, cx| {
            name.starts_with("pdf::")
                .then(|| cx.build_action(name, None).ok())
                .flatten()
        });
        let read = |path: &Path| read_optional(path).map_err(|error| error.to_string());
        let reload = |workspace: &mut Self,
                      keys: &mut Keymaps,
                      snapshot: &Result<Option<String>, String>,
                      cx: &mut Context<Self>| {
            if let Err(error) = snapshot
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|source| keys.reload(source.as_deref(), cx))
            {
                let mut args = FluentArgs::new();
                args.set("error", error);
                workspace.status = Some(tr_args("keymap-load-error", &args));
                cx.notify();
            }
        };
        let mut snapshot = read(&path);
        reload(self, &mut keys, &snapshot, cx);
        cx.spawn(async move |entity, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let next = cx
                    .background_executor()
                    .spawn({
                        let path = path.clone();
                        async move { read(&path) }
                    })
                    .await;
                if next != snapshot {
                    snapshot = next;
                    if entity
                        .update(cx, |workspace, cx| {
                            reload(workspace, &mut keys, &snapshot, cx)
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn watch_for_update(&self, installation: Installation, window: &Window, cx: &Context<Self>) {
        shell::restart::watch(installation, window, cx, |workspace, update, cx| {
            if workspace.window_state.update != update {
                workspace.window_state.update = update;
                cx.notify();
            }
        });
    }

    /// Show the released app's own updates (`shell::updates`).
    pub(crate) fn watch_releases(&self, window: &mut Window, cx: &mut Context<Self>) {
        updates::watch(window, cx);
        if let Some(status) = updates::status(cx) {
            updates::show(&status, |workspace: &mut Self| &mut workspace.status, cx);
        }
    }

    /// A newer version waits: a release, or a build installed over this one.
    fn update_ready(&self, cx: &App) -> bool {
        self.window_state.update.is_some() || updates::ready(cx)
    }

    fn check_for_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_ready(cx) {
            self.request_close(CloseTarget::Restart, window, cx);
        } else if updates::status(cx).is_some() {
            updates::check(cx);
        } else {
            self.status = Some(tr("update-not-released"));
            cx.notify();
        }
    }

    pub(super) fn note_recent(&mut self, path: PathBuf, folder: bool, cx: &mut Context<Self>) {
        if self.window_state.directory.is_none() {
            return;
        }
        match Recent::<PdfFiles>::record(path.clone(), folder, cx) {
            Ok(Some(result)) => {
                cx.spawn(async move |workspace, cx| {
                    if let Some(Err(error)) = result.await {
                        let _ = workspace.update(cx, |workspace, cx| {
                            workspace.report_path_error(&path, error);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Ok(None) => {}
            Err(error) => self.report_path_error(&path, error),
        }
    }

    pub(super) fn report_path_error(&mut self, path: &Path, error: impl std::fmt::Display) {
        self.report_diagnostic(super::diagnostics::Diagnostic::named(
            shell::l10n::key("open-error"),
            file_name(path),
            error,
        ));
    }

    pub(super) fn active_visit(&self) -> Option<PdfVisit> {
        let id = self.active?;
        let reader = &self.documents.get_id(id)?.reader;
        Some(PdfVisit {
            id,
            position: reader.position()?,
            zoom: reader.read_zoom(),
        })
    }

    pub(super) fn activate_document(&mut self, id: DocId, cx: &mut Context<Self>) {
        let before = self.active_visit();
        if self.active != Some(id) {
            self.page_jump = None;
            if let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) {
                tab.reader.clear_selection();
            }
        }
        self.compare.active = None;
        self.screens.active = None;
        self.active = Some(id);
        if let Some(after) = self.active_visit() {
            self.window_state.history.record(before, after);
        }
        cx.notify();
    }

    pub(super) fn history_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(current) = self.active_visit()
            && let Some(visit) = self.window_state.history.navigate(forward, current)
            && let Some(doc) = self.session.get(visit.id)
            && let Some(tab) = self.documents.iter_mut().find(|tab| tab.id == visit.id)
        {
            self.active = Some(doc.id);
            self.page_jump = None;
            tab.reader
                .restore_visit(visit.position, visit.zoom, &doc.info.pages);
            cx.notify();
        }
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.window_state.settings.is_none() {
            self.window_state.settings = Some(SettingsView::new(window, cx));
            cx.notify();
        }
    }

    pub(super) fn settings_overlay(
        &self,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.window_state.settings.as_ref()?;
        let mut general = view.general(p, cx);
        general
            .groups
            .insert(1, settings_view::updates(Box::new(CheckForUpdates), p, cx));
        let mut appearance = view.appearance(p, cx);
        appearance.groups.push(settings_view::ribbon(
            |s| !s.ribbon_collapsed,
            |s, v| s.ribbon_collapsed = !v,
            p,
            cx,
        ));
        let menus = crate::menus(tr("undo-pdf"), tr("redo-pdf"));
        let menus = menus.into_iter().map(|menu| {
            let commands = menu.items.into_iter().filter_map(|item| match item {
                MenuItem::Action { name, action, .. } => {
                    let binding =
                        window.highest_precedence_binding_for_action_in(&*action, &self.focus);
                    Shortcut::of(name, &*action, binding.as_ref())
                }
                _ => None,
            });
            (menu.name, commands.collect())
        });
        let shortcuts = settings_view::shortcuts(menus, "pdf::ToggleRibbon", p, cx);
        Some(view.render(
            vec![
                general,
                appearance,
                settings_view::assistants(p, cx),
                panels_page(p, cx),
                shortcuts,
            ],
            p,
            window,
            cx,
        ))
    }

    pub(super) fn active_tab(&self) -> Option<Tab> {
        self.compare
            .active
            .map(Tab::Compare)
            .or(self.screens.active.map(Tab::Screen))
            .or(self.active.map(Tab::Document))
    }

    pub(super) fn shared_titlebar(&self, p: Palette, cx: &Context<Self>) -> WindowTabs<Tab> {
        let mut tabs: Vec<_> = self
            .documents
            .iter()
            .map(|document| {
                let id = document.id;
                let path = document.path.clone();
                let workspace = cx.weak_entity();
                TitleTab {
                    id: Tab::Document(id),
                    element: ElementId::NamedInteger("tab".into(), id.0),
                    close: ElementId::NamedInteger("close-tab".into(), id.0),
                    title: document.title.clone(),
                    tooltip: frame::path_text(&path),
                    dirty: self.session.get(id).is_some_and(|doc| doc.dirty),
                    sign: CommandIcon::new(COLOR_PDF, CommandFamily::Red, p),
                    badges: Vec::new(),
                    file: None,
                    contents: None,
                    rename: None,
                    draggable: true,
                    wrap: Some(Box::new(move |tab| {
                        frame::path_menu(tab, path, p, workspace).into_any_element()
                    })),
                }
            })
            .collect();
        tabs.extend(self.compare.title_tabs(p));
        tabs.extend(self.screens.title_tabs(p));
        let leading = [
            (
                false,
                key("back"),
                regular::ARROW_LEFT,
                Box::new(Back) as Box<dyn Action>,
            ),
            (
                true,
                key("forward"),
                regular::ARROW_RIGHT,
                Box::new(Forward) as Box<dyn Action>,
            ),
        ]
        .map(|(forward, key, glyph, action)| {
            shell::title_bar::title_action(
                key,
                tr(key),
                glyph,
                action,
                self.window_state.history.can_navigate(forward),
                p,
                cx,
            )
            .into_any_element()
        })
        .into();
        let new_tab = title_button("new-tab", p, cx)
            .size(metrics::control_small(cx))
            .p(Pixels::ZERO)
            .accessibility_label(tr("new-tab"))
            .tooltip_with_action(tr("new-tab"), &NewTab, None)
            .child(icon(regular::ADD, metrics::ICON, p.title_ink))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewTab), cx));
        #[cfg(target_os = "windows")]
        let app_menu = Some(self.windows_menu(p, cx).into_any_element());
        #[cfg(not(target_os = "windows"))]
        let app_menu = None;
        let update = self.update_ready(cx).then(|| {
            frame::restart_button(tr("reader-update-ready-tooltip"), p, cx)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(Restart), cx))
                .into_any_element()
        });
        WindowTabs {
            tabs,
            active: self.active_tab(),
            app_menu,
            leading,
            trailing: vec![new_tab.into_any_element()],
            update,
            close_action: Box::new(CloseTab),
        }
    }

    #[cfg(target_os = "windows")]
    fn windows_menu(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::PopupMenuItem;
        let focus = self.focus.clone();
        frame::windows_menu(tr("app-name"), p, cx, move |menu, _, _| {
            [
                ("new-tab", Box::new(NewTab) as Box<dyn Action>),
                ("open-pdf", Box::new(OpenFile)),
                ("open-folder", Box::new(OpenFolder)),
                ("compare-with", Box::new(CompareWith)),
                ("save-pdf", Box::new(Save)),
                ("save-pdf-as", Box::new(SaveAs)),
                ("close-tab", Box::new(CloseTab)),
                ("settings", Box::new(ShowSettings)),
                ("quit", Box::new(Quit)),
            ]
            .into_iter()
            .fold(menu.action_context(focus.clone()), |menu, (key, action)| {
                menu.item(PopupMenuItem::new(tr(key)).action(action))
            })
        })
    }

    /// What is about what is in front, at the end of the names of the ribbon.
    pub(super) fn page_controls(&self, p: Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        self.view_controls(p, cx).into_iter().collect()
    }

    pub(super) fn sidebar_widths(&self, window: &Window, cx: &App) -> Fitted {
        let viewport = window.viewport_size().width.into();
        self.window_state.widths(cx).fit(viewport, self.columns(cx))
    }

    pub(super) fn window_bindings(root: Div, cx: &Context<Self>) -> Div {
        root.on_command(cx.listener(|workspace, _: &OpenFolder, window, cx| {
            workspace.open_folder_dialog(window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &Back, _, cx| workspace.history_step(false, cx)))
        .on_command(cx.listener(|workspace, _: &Forward, _, cx| workspace.history_step(true, cx)))
        .on_command(cx.listener(|workspace, _: &ShowSettings, window, cx| {
            workspace.open_settings(window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &ShowExplorer, window, cx| {
            workspace.open_panel(Panel::Explorer, window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &ToggleLeftSidebar, window, cx| {
            workspace.toggle_sidebar(SidebarSide::Left, window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &ToggleSidebar, window, cx| {
            workspace.toggle_sidebar(SidebarSide::Right, window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &CheckForUpdates, window, cx| {
            workspace.check_for_updates(window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &Restart, window, cx| {
            workspace.request_close(CloseTarget::Restart, window, cx)
        }))
    }
}

impl frame::Workspace for Workspace {
    type Tab = Tab;

    fn activate_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        match tab {
            Tab::Document(id) => {
                self.activate_document(id, cx);
                self.focus.focus(window, cx);
            }
            Tab::Compare(id) => {
                self.activate_comparison(id, cx);
                self.focus.focus(window, cx);
            }
            Tab::Screen(screen) => {
                self.show_screen(screen, cx);
                if screen == Screen::Tools {
                    self.refresh_tool_files(window, cx);
                }
                self.focus.focus(window, cx);
            }
        }
    }

    fn close_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        match tab {
            Tab::Document(id) => self.request_close(CloseTarget::Tab(id), window, cx),
            Tab::Compare(id) => self.close_comparison(id, window, cx),
            Tab::Screen(screen) => self.close_screen(screen, window, cx),
        }
    }

    fn move_tab(&mut self, from: Tab, to: Tab, cx: &mut Context<Self>) {
        if let (Tab::Document(from), Tab::Document(to)) = (from, to) {
            self.move_tab(from, to, cx);
        }
    }

    fn open_path(&mut self, path: PathBuf, _window: &mut Window, cx: &mut Context<Self>) {
        self.queue_open([path], cx);
    }

    fn reveal_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_explorer(path, window, cx);
    }

    fn reveal_in_workspace_label() -> SharedString {
        tr("reveal-workspace-explorer")
    }

    fn reveal_path_on_disk(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Err(error) = shell::fs::reveal_on_disk(path) {
            self.report_path_error(path, error);
            cx.notify();
        }
    }

    fn cancel_resize(&mut self) {
        self.window_state.sidebar_resize = None;
    }

    fn resize_sidebar(
        &mut self,
        column: Column,
        x: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let width = self.window_state.widths(cx).drag_width(
            column,
            x,
            window.viewport_size().width.into(),
            self.columns(cx),
        );
        if self.window_state.sidebar_resize != Some((column, width)) {
            self.window_state.sidebar_resize = Some((column, width));
            cx.notify();
        }
    }

    fn finish_sidebar_resize(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some((column, width)) = self.window_state.sidebar_resize.take() {
            self.change_settings(
                |settings| settings.sidebar_widths.set(column, width),
                window,
                cx,
            );
            cx.notify();
        }
    }
}

impl SettingsWorkspace for Workspace {
    type Settings = Settings;
    const NAME: &'static str = "SynckHub PDF";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    fn settings_view(&mut self) -> Option<&mut SettingsView> {
        self.window_state.settings.as_mut()
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_state.settings = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn keymap_path(&self) -> Option<PathBuf> {
        let directory = self.window_state.directory.as_ref()?;
        Some(directory.join("keymap.json"))
    }

    fn settings_error(&mut self, path: &Path, error: io::Error, cx: &mut Context<Self>) {
        self.report_path_error(path, error);
        cx.notify();
    }

    fn change_settings(
        &mut self,
        change: impl FnOnce(&mut Settings),
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(directory) = &self.window_state.directory else {
            // A window that keeps nothing still changes how it looks.
            change(cx.global_mut::<Settings>());
            cx.notify();
            return;
        };
        let path = directory.join("settings.json");
        if let Err(error) = SettingsFile::change(&path, change, window, cx) {
            self.report_path_error(&path, error);
            cx.notify();
        }
    }

    fn access_settings_file(&mut self, reveal: bool, _window: &Window, cx: &mut Context<Self>) {
        let Some(directory) = &self.window_state.directory else {
            return;
        };
        SettingsFile::access(
            directory.join("settings.json"),
            reveal.then_some(shell::fs::reveal_on_disk),
            self,
            |workspace, path, error, cx| {
                workspace.report_path_error(path, error);
                cx.notify();
            },
            cx,
        );
    }
}

impl SessionWorkspace for Workspace {
    type Snapshot = SessionSnapshot;

    fn session(&mut self) -> &mut session::Persistence<SessionSnapshot> {
        &mut self.window_state.checkpoints
    }

    fn session_snapshot(&self, end: Option<End>, _: &App) -> SessionSnapshot {
        let mut positions = self.window_state.positions.clone();
        positions.extend(
            self.documents
                .iter()
                .filter_map(|doc| Some((doc.path.clone(), doc.reader.saved_view()?))),
        );
        let tabs = match end {
            Some(End::Quit) => Vec::new(),
            _ => self.session_tabs(),
        };
        let active = self
            .active
            .and_then(|id| self.documents.get_id(id))
            .and_then(|doc| tabs.iter().position(|path| *path == doc.path));
        SessionSnapshot {
            folder: self.window_state.tree.as_ref().map(|tree| Folder {
                root: tree.root.clone(),
                expanded: tree.expanded_folders(),
            }),
            tabs,
            active,
            positions,
        }
    }

    fn session_path(&self) -> PathBuf {
        self.window_state
            .directory
            .as_ref()
            .expect("session enabled with a data directory")
            .join("session.json")
    }

    fn session_error(&mut self, path: &Path, error: io::Error, cx: &mut Context<Self>) {
        self.report_path_error(path, error);
        cx.notify();
    }
}

pub(super) fn command_control(
    label: &str,
    action: Box<dyn Action>,
    p: Palette,
    cx: &App,
) -> gpui_kit::component::button::Button {
    let label = tr(label);
    button(action.name(), p, cx)
        .accessibility_label(label.clone())
        .tooltip_with_action(label, &*action, None)
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}
