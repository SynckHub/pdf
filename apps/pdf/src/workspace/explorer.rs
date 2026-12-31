use gpui_kit::{
    base::TestTextExt,
    component::menu::{ContextMenuExt as _, PopupMenuItem},
};
use shell::{
    explorer::{
        FileEntry, FileTree, TreeRow, explorer_list, explorer_navigation, rows, sibling_positions,
    },
    icons::{COLOR_FOLDER, COLOR_FOLDER_OPEN},
    scrollbar::PanelList,
    workspace::{path_items, path_name},
};

use super::*;

impl Workspace {
    pub(super) fn open_folder_dialog(&self, window: &mut Window, cx: &Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("open-folder")),
        });
        cx.spawn_in(window, async move |workspace, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = workspace.update_in(cx, |workspace, window, cx| {
                workspace.queue_open(paths, cx);
                workspace.focus_explorer(window, cx);
            });
        })
        .detach();
    }

    pub(super) fn open_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match FileTree::new(path.clone()) {
            Ok(tree) => {
                self.window_state.tree = Some(tree);
                self.window_state.folder_notice = None;
                self.window_state.explorer_selection = None;
                self.window_state.explorer_picks.clear();
                self.note_recent(path, true, cx);
                self.panel_pending = Some(Panel::Explorer);
            }
            Err(error) => self.report_path_error(&path, error),
        }
        cx.notify();
    }

    /// Takes the folder out of the Explorer. The PDFs that are open stay open.
    fn close_folder(&mut self, cx: &mut Context<Self>) {
        self.window_state.tree = None;
        self.window_state.explorer_selection = None;
        self.window_state.explorer_picks.clear();
        cx.notify();
    }

    fn explorer_rows(&self, cx: &App) -> Vec<(FileEntry, usize)> {
        let paths = self.documents.iter().map(|doc| doc.path.as_path()).chain(
            cx.global::<Recent<window::PdfFiles>>()
                .explorer_paths()
                .map(PathBuf::as_path)
                // A folder that was closed is gone from here.
                .filter(|path| !path.is_dir()),
        );
        rows(self.window_state.tree.as_ref(), paths)
    }

    pub(super) fn focus_explorer(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_state.explorer_focus.focus(window, cx);
    }

    pub(super) fn reveal_explorer(
        &mut self,
        path: PathBuf,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tree) = self.window_state.tree.as_mut()
            && let Err(error) = tree.reveal(&path)
        {
            self.report_path_error(&path, error);
        }
        self.show_panel(Panel::Explorer, window, cx);
        self.window_state.explorer_selection = Some(path.clone());
        if let Some(index) = self
            .explorer_rows(cx)
            .iter()
            .position(|(entry, _)| entry.path == path)
        {
            self.window_state.explorer_scroll.scroll_to_item(index);
        }
        cx.defer_in(window, |workspace, window, cx| {
            workspace.focus_explorer(window, cx)
        });
        cx.notify();
    }

    fn activate_explorer_entry(&mut self, entry: &FileEntry, cx: &mut Context<Self>) {
        if entry.folder {
            if let Some(tree) = &mut self.window_state.tree {
                if let Err(error) = tree.toggle(&entry.path) {
                    self.report_path_error(&entry.path, error);
                }
            } else {
                self.open_folder(entry.path.clone(), cx);
            }
        } else {
            self.queue_open([entry.path.clone()], cx);
        }
        cx.notify();
    }

    fn click_explorer_entry(
        &mut self,
        entry: &FileEntry,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if modifiers.secondary(cx) || modifiers.shift {
            self.pick_explorer_entry(entry, modifiers.shift, cx);
            self.focus_explorer(window, cx);
            return;
        }
        self.window_state.explorer_picks.clear();
        self.window_state.explorer_selection = Some(entry.path.clone());
        self.activate_explorer_entry(entry, cx);
        if entry.folder {
            self.focus_explorer(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
    }

    /// Selects one more file, or all from the last one to it, for the tools.
    fn pick_explorer_entry(&mut self, entry: &FileEntry, extend: bool, cx: &mut Context<Self>) {
        let rows = self.explorer_rows(cx);
        let state = &mut self.window_state;
        let place = |path: &Path| rows.iter().position(|(row, _)| row.path == path);
        let last = state.explorer_selection.clone();
        // The one selected with a plain click is the first of them.
        if state.explorer_picks.is_empty()
            && let Some(first) = &last
            && first != &entry.path
            && rows
                .iter()
                .any(|(row, _)| &row.path == first && !row.folder)
        {
            state.explorer_picks.insert(first.clone());
        }
        let from = last.as_deref().filter(|_| extend).and_then(place);
        match from.zip(place(&entry.path)) {
            Some((from, to)) => {
                let range = &rows[from.min(to)..=from.max(to)];
                let files = range.iter().filter(|(row, _)| !row.folder);
                state
                    .explorer_picks
                    .extend(files.map(|(row, _)| row.path.clone()));
            }
            None if entry.folder => return,
            None if state.explorer_picks.remove(&entry.path) => {}
            None => {
                state.explorer_picks.insert(entry.path.clone());
            }
        }
        if !extend {
            state.explorer_selection = Some(entry.path.clone());
        }
        cx.notify();
    }

    fn select_accessible_explorer_entry(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<FileEntry> {
        let (index, (entry, _)) = self
            .explorer_rows(cx)
            .into_iter()
            .enumerate()
            .find(|(_, (entry, _))| entry.path == path)?;
        self.window_state.explorer_selection = Some(entry.path.clone());
        self.window_state.explorer_scroll.scroll_to_item(index);
        self.focus_explorer(window, cx);
        cx.notify();
        Some(entry)
    }

    fn explorer_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let rows = self.explorer_rows(cx);
        let selection = self.window_state.explorer_selection.as_ref();
        let current = rows
            .iter()
            .position(|(row, _)| Some(&row.path) == selection);
        match key {
            "down" | "up" => {
                self.window_state.explorer_picks.clear();
                let index = current.map_or(0, |index| {
                    if key == "down" {
                        index.saturating_add(1)
                    } else {
                        index.saturating_sub(1)
                    }
                });
                if let Some((entry, _)) = rows.get(index) {
                    self.window_state.explorer_selection = Some(entry.path.clone());
                    self.window_state.explorer_scroll.scroll_to_item(index);
                }
            }
            "enter" | "space" => {
                if let Some((entry, _)) = current
                    .and_then(|index| rows.get(index))
                    .or_else(|| rows.first())
                {
                    self.activate_explorer_entry(entry, cx);
                }
            }
            "left" | "right" => {
                if let Some((entry, _)) = current.and_then(|index| rows.get(index))
                    && entry.folder
                    && self.window_state.tree.as_ref().is_some_and(|tree| {
                        tree.children(&entry.path).is_some() != (key == "right")
                    })
                {
                    self.activate_explorer_entry(entry, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn explorer_actions(&self, p: Palette, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .gap(metrics::S4)
            .child(
                command_control(key("open-folder"), Box::new(OpenFolder), p, cx)
                    .size(metrics::control_small(cx))
                    .p(Pixels::ZERO)
                    .child(icon(regular::FOLDER_OPEN, metrics::ICON, p.ink)),
            )
            .child(
                command_control(key("open-pdf"), Box::new(OpenFile), p, cx)
                    .size(metrics::control_small(cx))
                    .p(Pixels::ZERO)
                    .child(icon(regular::DOCUMENT_ARROW_LEFT, metrics::ICON, p.ink)),
            )
            .into_any_element()
    }

    /// The tree, and how many rows it has.
    pub(super) fn explorer_panel(
        &self,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> (AnyElement, usize) {
        let explorer = &self.window_state;
        let active_path = self
            .documents
            .iter()
            .find(|doc| Some(doc.id) == self.active)
            .map(|doc| &doc.path);
        let focused = explorer.explorer_focus.contains_focused(window, cx);
        let rows = self.explorer_rows(cx);
        let count = rows.len();
        let mut list = explorer_list();
        if rows.is_empty() {
            list = list.child(
                div()
                    .px(metrics::ROW_INSET)
                    .py(metrics::S8)
                    .text_color(p.muted)
                    .child(tr("explorer-empty")),
            );
        }
        let positions = sibling_positions(rows.iter().map(|(_, depth)| *depth));
        for (index, ((entry, depth), (position, siblings))) in
            rows.into_iter().zip(positions).enumerate()
        {
            let label = path_name(&entry.path);
            let selected = match explorer.explorer_picks.is_empty() {
                true => explorer.explorer_selection.as_ref() == Some(&entry.path),
                false => explorer.explorer_picks.contains(&entry.path),
            };
            let active = active_path == Some(&entry.path);
            let expanded = explorer
                .tree
                .as_ref()
                .is_some_and(|tree| tree.children(&entry.path).is_some());
            // A file has the icon of its tab.
            let file = CommandIcon::new(COLOR_PDF, CommandFamily::Red, p);
            let glyph = if expanded {
                COLOR_FOLDER_OPEN
            } else if entry.folder {
                COLOR_FOLDER
            } else {
                file.glyph
            };
            let path = entry.path.clone();
            let hint = path.clone();
            let row = TreeRow {
                id: std::sync::Arc::<Path>::from(path.as_path()).into(),
                label: label.clone(),
                inset: shell::explorer::indent(depth),
                depth,
                position,
                siblings,
                expanded: entry.folder.then_some(expanded),
                active,
                selected,
                focused: focused
                    && (selected || (explorer.explorer_selection.is_none() && index == 0)),
                show_focus: window.last_input_was_keyboard(),
            }
            .render(p, cx)
            .child(shell::explorer::tree_icon(glyph, file.ink))
            .child(
                div()
                    .min_w(Pixels::ZERO)
                    .truncate()
                    .child(label.clone().test_text(label)),
            )
            .map(|row| shell::widgets::path_hint(row, &hint))
            .on_a11y_action(AccessibleAction::Focus, {
                let path = path.clone();
                shell::accessibility::listen(cx, move |workspace, window, cx| {
                    workspace.select_accessible_explorer_entry(&path, window, cx);
                })
            })
            .when(entry.folder, |row| {
                [AccessibleAction::Expand, AccessibleAction::Collapse]
                    .into_iter()
                    .fold(row, |row, action| {
                        let path = path.clone();
                        row.on_a11y_action(
                            action,
                            shell::accessibility::listen(cx, move |workspace, window, cx| {
                                let open = workspace
                                    .window_state
                                    .tree
                                    .as_ref()
                                    .is_some_and(|tree| tree.children(&path).is_some());
                                if open == (action == AccessibleAction::Collapse)
                                    && let Some(entry) = workspace
                                        .select_accessible_explorer_entry(&path, window, cx)
                                {
                                    workspace.activate_explorer_entry(&entry, cx);
                                }
                            }),
                        )
                    })
            })
            .on_a11y_action(AccessibleAction::Click, {
                let path = path.clone();
                shell::accessibility::listen(cx, move |workspace, window, cx| {
                    if let Some(entry) =
                        workspace.select_accessible_explorer_entry(&path, window, cx)
                    {
                        workspace.click_explorer_entry(&entry, Modifiers::none(), window, cx);
                    }
                })
            })
            .on_click(
                cx.listener(move |workspace, event: &ClickEvent, window, cx| {
                    workspace.click_explorer_entry(&entry, event.modifiers(), window, cx);
                }),
            );
            // The menu of one of the selected files is that of all of them.
            let files = match explorer.explorer_picks.contains(&path) {
                true => explorer.explorer_picks.iter().cloned().collect(),
                false => vec![path.clone()],
            };
            let workspace = cx.weak_entity();
            let is_root = explorer.tree.as_ref().is_some_and(|tree| tree.root == path);
            let row = row.when(is_root, |row| {
                let label = tr("explorer-close-folder");
                row.group("explorer-root").child(
                    button("explorer-close-folder", p, cx)
                        .size(metrics::control_mini())
                        .p(Pixels::ZERO)
                        .flex_shrink_0()
                        .ml_auto()
                        .invisible()
                        .group_hover("explorer-root", |close| close.visible())
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .child(icon(regular::DISMISS, metrics::SMALL_ICON, p.ink))
                        .on_click(cx.listener(|workspace, _, _, cx| {
                            cx.stop_propagation();
                            workspace.close_folder(cx);
                        })),
                )
            });
            list = list.child(row.context_menu(move |menu, _, _| {
                let menu = [Kind::Combine, Kind::Split]
                    .into_iter()
                    .fold(menu, |menu, kind| {
                        let (files, workspace) = (files.clone(), workspace.clone());
                        menu.item(
                            PopupMenuItem::new(tr(kind.label()))
                                .icon(kind.sign(p).menu())
                                .on_click(move |_, window, cx| {
                                    let _ = workspace.update(cx, |workspace, cx| {
                                        workspace.window_state.explorer_picks.clear();
                                        workspace.use_tool(kind, files.clone(), window, cx);
                                    });
                                }),
                        )
                    });
                let menu = path_items(menu.separator(), &path, p, &workspace);
                let workspace = workspace.clone();
                menu.when(is_root, |menu| {
                    menu.separator().item(
                        PopupMenuItem::new(tr("explorer-close-folder"))
                            .icon(
                                CommandIcon::new(regular::DISMISS, CommandFamily::Neutral, p)
                                    .menu(),
                            )
                            .on_click(move |_, _, cx| {
                                let _ = workspace
                                    .update(cx, |workspace, cx| workspace.close_folder(cx));
                            }),
                    )
                })
            }));
        }
        let body = explorer_navigation(
            &explorer.explorer_focus,
            focused && explorer.explorer_selection.is_none(),
            p,
            window,
        )
        .on_key_down(cx.listener(|workspace, event: &KeyDownEvent, window, cx| {
            if event.keystroke.modifiers == Modifiers::none()
                && workspace.explorer_key(&event.keystroke.key, cx)
            {
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
        .child(PanelList::new("explorer-scroll", list).tracked(&explorer.explorer_scroll));
        (body.into_any_element(), count)
    }
}
