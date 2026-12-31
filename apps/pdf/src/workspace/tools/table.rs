//! The files of the tools, as a table.

use gpui_kit::{
    base::Disableable as _,
    component::{
        Selectable as _,
        menu::{ContextMenuExt as _, PopupMenuItem},
    },
};
use shell::{panels::tools::segments, start::changed_text, widgets::input};

use super::*;

const GRIP: Pixels = px(20.);
const NUMBER: Pixels = px(44.);
const COUNT: Pixels = px(52.);
const USED: Pixels = px(120.);
const SIZE: Pixels = px(72.);
const CHANGED: Pixels = px(124.);
/// Below these the columns that say the least leave their room to the name.
const ROOM_FOR_CHANGED: Pixels = px(660.);
const ROOM_FOR_SIZE: Pixels = px(520.);

/// A file on its way to another place in the table.
#[derive(Clone)]
pub(super) struct RowDrag {
    pub index: usize,
    pub label: SharedString,
    pub palette: Palette,
}

impl Render for RowDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.chip(cx)
    }
}

impl RowDrag {
    /// What one sees below the pointer.
    pub fn chip(&self, cx: &App) -> Div {
        div()
            .bg(self.palette.panel)
            .text_color(self.palette.ink)
            .text_size(metrics::text(cx))
            .border(metrics::SEPARATOR)
            .border_color(self.palette.border)
            .rounded(metrics::RADIUS)
            .px(metrics::S12)
            .py(metrics::S6)
            .child(self.label.clone())
    }
}

/// `2.1 MB`, as the Finder counts.
pub(super) fn size_text(bytes: u64) -> SharedString {
    let mut args = FluentArgs::new();
    let (label, value) = match bytes {
        ..1_000_000 => ("tools-kilobytes", (bytes as f64 / 1_000.).ceil()),
        ..1_000_000_000 => ("tools-megabytes", (bytes as f64 / 100_000.).round() / 10.),
        _ => (
            "tools-gigabytes",
            (bytes as f64 / 100_000_000.).round() / 10.,
        ),
    };
    args.set("size", value);
    tr_args(label, &args)
}

/// What takes a file to its new place: before this one or after it.
pub(super) fn takes_rows<E>(element: E, index: usize, p: Palette, cx: &Context<Workspace>) -> E
where
    E: InteractiveElement + Styled,
{
    element
        .drag_over::<RowDrag>(move |row, drag, _, _| match drag.index.cmp(&index) {
            std::cmp::Ordering::Less => row.border_b(metrics::S2).border_color(p.accent_ink),
            std::cmp::Ordering::Equal => row,
            std::cmp::Ordering::Greater => row.border_t(metrics::S2).border_color(p.accent_ink),
        })
        .on_drop(cx.listener(move |workspace, drag: &RowDrag, window, cx| {
            workspace.tools.move_row(drag.index, index, window, cx);
        }))
}

impl Tools {
    pub(in crate::workspace) fn render(
        &mut self,
        saved: Vec<String>,
        p: Palette,
        window: &mut Window,
        cx: &Context<Workspace>,
    ) -> AnyElement {
        let body = if self.rows.is_empty() {
            self.empty(p, cx).into_any_element()
        } else {
            match self.shown {
                Shown::Files => self.files(p, cx).into_any_element(),
                Shown::Pages => self.page_groups(p, window, cx).into_any_element(),
            }
        };
        let middle = div()
            .id("tools-files")
            .test_support()
            .flex_1()
            .min_w(Pixels::ZERO)
            .h_full()
            .flex()
            .flex_col()
            .child(self.bar(p, cx))
            .child(body)
            .relative()
            .children(self.large_page(p, window, cx))
            .drag_over::<ExternalPaths>(move |area, _, _, _| area.bg(p.selection))
            .on_drop(
                cx.listener(|workspace, dropped: &ExternalPaths, window, cx| {
                    workspace.add_tool_files(dropped.paths().to_vec(), window, cx);
                }),
            );
        div()
            .size_full()
            .flex()
            .bg(p.ribbon)
            .text_color(p.ink)
            .text_size(metrics::text(cx))
            .child(middle)
            .child(self.side(saved, p, cx))
            .into_any_element()
    }

    fn bar(&self, p: Palette, cx: &Context<Workspace>) -> Div {
        let add = |id: &'static str, glyph, folders: bool| {
            button(id, p, cx)
                .border(metrics::SEPARATOR)
                .border_color(p.border)
                .bg(p.paper)
                .child(icon(glyph, metrics::ICON, p.ink))
                .label_text(tr(id), cx)
                .disabled(self.busy)
                .on_click(cx.listener(move |workspace, _, window, cx| {
                    workspace.pick_tool_files(folders, window, cx);
                }))
        };
        let shows = |shown: Shown, id: &'static str| {
            button(id, p, cx)
                .h(metrics::control_small(cx))
                .label_text(tr(id), cx)
                .selected(self.shown == shown)
                .toggled(self.shown == shown)
                .on_click(cx.listener(move |workspace, _, _, cx| {
                    workspace.tools.shown = shown;
                    cx.notify();
                }))
        };
        let mut args = FluentArgs::new();
        args.set("files", self.rows.len());
        args.set("pages", self.rows.iter().map(Row::count).sum::<usize>());
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(metrics::S8)
            .px(metrics::S16)
            .py(metrics::S8)
            .border_b(metrics::SEPARATOR)
            .border_color(p.border)
            .child(add(key("tools-add-files"), regular::ADD, false))
            .child(add(key("tools-add-folder"), regular::FOLDER_ADD, true))
            .when(!self.rows.is_empty(), |bar| {
                bar.child(
                    button("tools-clear", p, cx)
                        .label_text(tr("tools-clear"), cx)
                        .disabled(self.busy)
                        .on_click(cx.listener(|workspace, _, window, cx| {
                            workspace.tools.clear(window);
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .truncate()
                    .text_right()
                    .text_color(p.muted)
                    .when(!self.rows.is_empty(), |sum| {
                        sum.child(tr_args("tools-sum", &args))
                    }),
            )
            .child(
                segments(
                    p,
                    [
                        shows(Shown::Files, key("tools-show-files")),
                        shows(Shown::Pages, key("tools-show-pages")),
                    ],
                )
                .w(px(132.))
                .flex_shrink_0(),
            )
    }

    fn empty(&self, p: Palette, cx: &Context<Workspace>) -> Div {
        div().flex_1().min_h(Pixels::ZERO).p(metrics::S16).child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics::S12)
                .border(metrics::SEPARATOR)
                .border_dashed()
                .border_color(p.muted)
                .rounded(metrics::RADIUS_CARD)
                .text_color(p.muted)
                .child(shell::widgets::picture(
                    self.kind.sign(p),
                    metrics::START_TILE_ICON,
                    cx,
                ))
                .child(tr("tools-drop")),
        )
    }

    /// What a file is called in the first column.
    pub(super) fn number(&self, index: usize) -> SharedString {
        match self.kind {
            Kind::Bundle => make::exhibit_code(index, self.options.lettered).into(),
            _ => (index + 1).to_string().into(),
        }
    }

    fn files(&self, p: Palette, cx: &Context<Workspace>) -> Div {
        let width = self
            .table
            .handle()
            .0
            .borrow()
            .base_handle
            .bounds()
            .size
            .width;
        // The first frame does not know yet.
        let has_room = |least: Pixels| width == Pixels::ZERO || width >= least;
        let (has_size, has_changed) = (has_room(ROOM_FOR_SIZE), has_room(ROOM_FOR_CHANGED));
        let cell = |width: Pixels| div().w(width).flex_shrink_0();
        let head = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(metrics::S16)
            .px(metrics::S16)
            .py(metrics::S6)
            .border_b(metrics::SEPARATOR)
            .border_color(p.border)
            .text_size(metrics::text_small(cx))
            .text_color(p.muted)
            .child(cell(GRIP))
            .child(cell(NUMBER).child(match self.kind {
                Kind::Bundle => tr("tools-exhibit"),
                _ => "#".into(),
            }))
            .child(div().flex_1().child(tr("tools-name")))
            .child(cell(COUNT).text_right().child(tr("tools-pages")))
            .when(self.kind.by_page(), |head| {
                head.child(cell(USED).child(tr(match self.kind {
                    kind if kind.changes_pages() => "tools-change-pages",
                    _ => "tools-use-pages",
                })))
            })
            .when(has_size, |head| {
                head.child(cell(SIZE).text_right().child(tr("tools-size")))
            })
            .when(has_changed, |head| {
                head.child(cell(CHANGED).child(tr("tools-changed")))
            })
            .child(cell(metrics::control_small(cx)));
        let rows = uniform_list(
            "tools-table",
            self.rows.len(),
            cx.processor(move |workspace, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|index| {
                        workspace
                            .tools
                            .row(index, (has_size, has_changed), p, cx)
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(self.table.handle())
        .flex_1()
        .min_h(Pixels::ZERO);
        div()
            .flex_1()
            .min_h(Pixels::ZERO)
            .flex()
            .flex_col()
            .child(head)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .flex()
                    .flex_col()
                    .child(rows)
                    .child(self.table.overlay()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .m(metrics::S16)
                    .p(metrics::S12)
                    .border(metrics::SEPARATOR)
                    .border_dashed()
                    .border_color(p.border)
                    .rounded(metrics::RADIUS_CARD)
                    .text_center()
                    .text_color(p.muted)
                    .child(tr("tools-drop")),
            )
    }

    fn row(
        &self,
        index: usize,
        (has_size, has_changed): (bool, bool),
        p: Palette,
        cx: &Context<Workspace>,
    ) -> impl IntoElement + use<> {
        let row = &self.rows[index];
        let key = row.key;
        let cell = |width: Pixels| div().w(width).flex_shrink_0().text_color(p.muted);
        let name = file_name(&row.path);
        let is_wrong = row.look().is_some() && row.pages(self.kind, cx).is_none();
        let trouble = match &row.state {
            State::Failed(trouble) => Some(trouble),
            _ => None,
        };
        let sign = match PdfFiles::accepts(&row.path) {
            true => CommandIcon::new(COLOR_PDF, CommandFamily::Red, p),
            false => CommandIcon::new(regular::IMAGE, CommandFamily::Blue, p),
        };
        let path = row.path.clone();
        let line = div()
            .id(("tools-file", key))
            .test_support()
            .w_full()
            .h(metrics::row_double(cx))
            .flex()
            .items_center()
            .gap(metrics::S16)
            .px(metrics::S16)
            .border_b(metrics::SEPARATOR)
            .border_color(p.border)
            .hover(move |row| row.bg(p.hover))
            .child(
                div()
                    .id(("tools-grip", key))
                    .w(GRIP)
                    .flex_shrink_0()
                    .cursor_grab()
                    .child(icon(regular::LINE_HORIZONTAL_3, metrics::ICON, p.muted)),
            )
            .child(
                cell(NUMBER)
                    .when(self.kind == Kind::Bundle, |cell| {
                        cell.text_color(p.accent_ink)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(self.number(index)),
            )
            .child(
                div()
                    .id(("tools-name", key))
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .items_center()
                    .gap(metrics::S8)
                    .map(|cell| shell::widgets::path_hint(cell, &row.path))
                    .child(shell::widgets::picture(sign, metrics::ICON, cx))
                    .child(
                        div()
                            .min_w(Pixels::ZERO)
                            .flex()
                            .flex_col()
                            .child(div().truncate().child(name.clone()))
                            .children(trouble.map(|trouble| {
                                div()
                                    .truncate()
                                    .text_size(metrics::text_small(cx))
                                    .text_color(p.markup)
                                    .child(trouble.message.clone())
                            })),
                    )
                    .when(trouble.is_some_and(|trouble| trouble.locked), |cell| {
                        let path = path.clone();
                        cell.child(
                            button(("tools-unlock", key), p, cx)
                                .label_text(tr("tools-open-file"), cx)
                                .on_click(cx.listener(move |workspace, _, _, cx| {
                                    workspace.queue_open([path.clone()], cx);
                                })),
                        )
                    }),
            )
            .child(cell(COUNT).text_right().child(match &row.state {
                State::Reading => "…".into(),
                State::Ready(look) => look.pages.len().to_string(),
                State::Failed(_) => String::new(),
            }))
            .when(self.kind.by_page(), |line| {
                line.child(
                    div().w(USED).flex_shrink_0().child(
                        input(&row.used, cx)
                            .disabled(self.busy || trouble.is_some())
                            .aria_label(tr("tools-use-pages"))
                            .when(is_wrong, |field| field.border_color(p.markup)),
                    ),
                )
            })
            .when(has_size, |line| {
                line.child(cell(SIZE).text_right().child(size_text(row.size)))
            })
            .when(has_changed, |line| {
                line.child(
                    cell(CHANGED)
                        .truncate()
                        .children(row.changed.map(changed_text)),
                )
            })
            .child(
                button(("tools-take-out", key), p, cx)
                    .size(metrics::control_small(cx))
                    .p(Pixels::ZERO)
                    .accessibility_label(tr("tools-take-out"))
                    .tooltip(tr("tools-take-out"))
                    .disabled(self.busy)
                    .child(icon(regular::DISMISS, metrics::SMALL_ICON, p.muted))
                    .on_click(cx.listener(move |workspace, _, window, cx| {
                        workspace.tools.take_out(key, window);
                        cx.notify();
                    })),
            )
            .on_drag(
                RowDrag {
                    index,
                    label: name.into(),
                    palette: p,
                },
                |drag, _, _, cx| cx.new(|_| drag.clone()),
            );
        let last = index + 1 == self.rows.len();
        let workspace = cx.weak_entity();
        takes_rows(line, index, p, cx).context_menu(move |menu, _, _| {
            let moves = |label: &str, to: usize| {
                let workspace = workspace.clone();
                PopupMenuItem::new(tr(label)).on_click(move |_, window, cx| {
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.tools.move_row(index, to, window, cx);
                    });
                })
            };
            let menu = menu
                .item(moves("tools-move-up", index.saturating_sub(1)).disabled(index == 0))
                .item(moves("tools-move-down", index + 1).disabled(last))
                .separator();
            let (opens, path_to_open) = (workspace.clone(), path.clone());
            let menu = menu.item(PopupMenuItem::new(tr("tools-open-file")).on_click(
                move |_, _, cx| {
                    let _ = opens.update(cx, |workspace, cx| {
                        workspace.queue_open([path_to_open.clone()], cx);
                    });
                },
            ));
            shell::workspace::path_items(menu, &path, p, &workspace)
        })
    }
}
