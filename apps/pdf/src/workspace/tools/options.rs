//! How a tool works, at the right of the files: the options, where to save,
//! what one gets, and the button that makes it. The list of the tools is here too.

use gpui_kit::{
    base::Disableable as _,
    component::{
        Selectable as _,
        checkbox::Checkbox,
        menu::{DropdownMenu as _, PopupMenuItem},
        radio::Radio,
    },
};
use shell::{
    panels::tools::{section, segments},
    settings_view::select_button,
    widgets::{input, path_hint, primary_button},
};

use pdfcraft_engine::HIDDEN;

use super::*;

const WIDTH: Pixels = px(300.);
const CONTROL: Pixels = px(150.);
const NUMBER: Pixels = px(72.);
/// How many of the PDFs it makes are named.
const NAMED: usize = 8;

fn line(label: SharedString, control: impl IntoElement, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(metrics::S8)
        .min_h(metrics::control(cx))
        .child(div().min_w(Pixels::ZERO).child(label))
        .child(control)
}

impl Tools {
    fn check(
        &self,
        id: &'static str,
        value: bool,
        set: fn(&mut Options, bool),
        cx: &Context<Workspace>,
    ) -> Checkbox {
        Checkbox::new(id)
            .label(tr(id))
            .checked(value)
            .disabled(self.busy)
            .on_change(cx.listener(move |workspace, value: &bool, window, cx| {
                workspace
                    .tools
                    .change(|options| set(options, *value), window, cx);
            }))
    }

    fn choice<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        value: T,
        options: Vec<(T, SharedString)>,
        set: fn(&mut Options, T),
        p: Palette,
        cx: &Context<Workspace>,
    ) -> Div {
        let shown = options.iter().find(|(option, _)| *option == value);
        let shown = shown.map(|(_, label)| label.clone()).unwrap_or_default();
        let workspace = cx.weak_entity();
        let control = select_button(id, shown, tr(id), p, cx)
            .w(CONTROL)
            .bg(p.paper)
            .disabled(self.busy)
            .dropdown_menu(move |menu, _, _| {
                options.iter().fold(menu, |menu, (option, label)| {
                    let (option, workspace) = (*option, workspace.clone());
                    menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(option == value)
                            .on_click(move |_, window, cx| {
                                let _ = workspace.update(cx, |workspace, cx| {
                                    workspace.tools.change(
                                        |options| set(options, option),
                                        window,
                                        cx,
                                    );
                                });
                            }),
                    )
                })
            });
        line(tr(id), control, cx)
    }

    fn field(&self, field: &Entity<InputState>, label: &str, width: Pixels, cx: &App) -> Div {
        div().w(width).flex_shrink_0().child(
            input(field, cx)
                .w_full()
                .disabled(self.busy)
                .aria_label(tr(label)),
        )
    }

    fn how(&self, fields: &Fields, p: Palette, cx: &Context<Workspace>) -> Vec<AnyElement> {
        let options = &self.options;
        let quiet = |label: &str| {
            div()
                .text_size(metrics::text_small(cx))
                .text_color(p.muted)
                .child(tr(label))
                .into_any_element()
        };
        let papers = || {
            PAPERS
                .iter()
                .enumerate()
                .map(|(index, (name, _))| (Some(index), SharedString::from(*name)))
        };
        match self.kind {
            Kind::Combine => vec![
                self.choice(
                    key("tools-bookmarks"),
                    options.bookmarks,
                    vec![
                        (Bookmarks::Files, tr("tools-bookmarks-files")),
                        (Bookmarks::Kept, tr("tools-bookmarks-kept")),
                        (Bookmarks::None, tr("tools-none")),
                    ],
                    |options, value| options.bookmarks = value,
                    p,
                    cx,
                )
                .into_any_element(),
                self.choice(
                    key("tools-page-size"),
                    options.paper,
                    std::iter::once((None, tr("tools-page-size-kept")))
                        .chain(papers())
                        .collect(),
                    |options, value| options.paper = value,
                    p,
                    cx,
                )
                .into_any_element(),
                self.check(
                    key("tools-contents-start"),
                    options.contents,
                    |options, value| options.contents = value,
                    cx,
                )
                .into_any_element(),
                self.check(
                    key("tools-names"),
                    options.names,
                    |options, value| options.names = value,
                    cx,
                )
                .into_any_element(),
                self.check(
                    key("tools-right-hand"),
                    options.right_hand,
                    |options, value| options.right_hand = value,
                    cx,
                )
                .into_any_element(),
            ],
            Kind::Bundle => {
                let codes = |lettered: bool, id: &'static str| {
                    button(id, p, cx)
                        .h(metrics::control_small(cx))
                        .label_text(tr(id), cx)
                        .selected(options.lettered == lettered)
                        .toggled(options.lettered == lettered)
                        .disabled(self.busy)
                        .on_click(cx.listener(move |workspace, _, window, cx| {
                            workspace.tools.change(
                                |options| options.lettered = lettered,
                                window,
                                cx,
                            );
                        }))
                };
                let codes = segments(
                    p,
                    [
                        codes(true, key("tools-letters")),
                        codes(false, key("tools-digits")),
                    ],
                )
                .w(CONTROL);
                vec![
                    line(tr("tools-exhibits"), codes, cx).into_any_element(),
                    self.choice(
                        key("tools-numbers"),
                        options.numbers,
                        vec![
                            (Numbers::Bates, tr("tools-numbers-bates")),
                            (Numbers::Plain, tr("tools-digits")),
                            (Numbers::None, tr("tools-none")),
                        ],
                        |options, value| options.numbers = value,
                        p,
                        cx,
                    )
                    .into_any_element(),
                    self.check(
                        key("tools-index-start"),
                        options.index,
                        |options, value| options.index = value,
                        cx,
                    )
                    .into_any_element(),
                    self.check(
                        key("tools-stamp"),
                        options.stamp,
                        |options, value| options.stamp = value,
                        cx,
                    )
                    .into_any_element(),
                    self.check(
                        key("tools-covers"),
                        options.covers,
                        |options, value| options.covers = value,
                        cx,
                    )
                    .into_any_element(),
                ]
            }
            Kind::Mix => vec![
                self.check(
                    key("tools-backwards"),
                    options.backwards,
                    |options, value| options.backwards = value,
                    cx,
                )
                .into_any_element(),
                line(
                    tr("tools-run"),
                    self.field(&fields.run, "tools-run", NUMBER, cx),
                    cx,
                )
                .into_any_element(),
            ],
            Kind::Split => {
                let by = |by: SplitBy, id: &'static str| {
                    Radio::new(id)
                        .label(tr(id))
                        .checked(options.by == by)
                        .disabled(self.busy)
                        .on_change(cx.listener(move |workspace, _: &bool, window, cx| {
                            workspace
                                .tools
                                .change(|options| options.by = by, window, cx);
                        }))
                };
                let row = |radio: Radio| {
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(metrics::S8)
                        .min_h(metrics::control(cx))
                        .child(radio)
                };
                vec![
                    row(by(SplitBy::Cuts, key("tools-split-cuts"))).into_any_element(),
                    row(by(SplitBy::Count, key("tools-split-count")))
                        .child(self.field(&fields.count, "tools-split-count", NUMBER, cx))
                        .into_any_element(),
                    row(by(SplitBy::Size, key("tools-split-size")))
                        .child(self.field(&fields.megabytes, "tools-split-size", NUMBER, cx))
                        .into_any_element(),
                    quiet("tools-split-hint"),
                ]
            }
            Kind::Extract => vec![
                self.check(
                    key("tools-each"),
                    options.each,
                    |options, value| options.each = value,
                    cx,
                )
                .into_any_element(),
                quiet("tools-extract-hint"),
            ],
            Kind::Rotate => vec![
                self.choice(
                    key("tools-turn"),
                    options.degrees,
                    vec![
                        (90, tr("tools-turn-right")),
                        (270, tr("tools-turn-left")),
                        (180, tr("tools-turn-over")),
                    ],
                    |options, value| options.degrees = value,
                    p,
                    cx,
                )
                .into_any_element(),
                self.choice(
                    key("tools-which"),
                    options.which,
                    vec![
                        (Which::All, tr("tools-which-all")),
                        (Which::Odd, tr("tools-which-odd")),
                        (Which::Even, tr("tools-which-even")),
                    ],
                    |options, value| options.which = value,
                    p,
                    cx,
                )
                .into_any_element(),
            ],
            Kind::Resize => {
                let mut how = vec![
                    self.choice(
                        key("tools-paper"),
                        options.size,
                        papers().chain([(None, tr("resize-custom"))]).collect(),
                        |options, value| options.size = value,
                        p,
                        cx,
                    )
                    .into_any_element(),
                ];
                if options.size.is_none() {
                    for (field, label) in [
                        (&fields.width, key("resize-width")),
                        (&fields.height, key("resize-height")),
                    ] {
                        let control = self.field(field, label, NUMBER, cx);
                        how.push(line(tr(label), control, cx).into_any_element());
                    }
                }
                how.push(
                    self.choice(
                        key("tools-contents-of-page"),
                        options.fill,
                        vec![(false, tr("tools-fit-all")), (true, tr("tools-fill-page"))],
                        |options, value| options.fill = value,
                        p,
                        cx,
                    )
                    .into_any_element(),
                );
                how
            }
            Kind::Crop => fields
                .margins
                .iter()
                .zip([
                    key("crop-left"),
                    key("crop-top"),
                    key("crop-right"),
                    key("crop-bottom"),
                ])
                .map(|(field, label)| {
                    let control = self.field(field, label, NUMBER, cx);
                    line(tr(label), control, cx).into_any_element()
                })
                .chain([quiet("tools-crop-hint")])
                .collect(),
            Kind::Export => {
                let formats = [
                    (Format::Word, "tools-format-word"),
                    (Format::PowerPoint, "tools-format-powerpoint"),
                    (Format::Text, "tools-format-text"),
                    (Format::Png, "tools-format-png"),
                    (Format::Jpeg, "tools-format-jpeg"),
                    (Format::Pictures, "tools-format-pictures"),
                ];
                let mut how = vec![
                    self.choice(
                        key("tools-format"),
                        options.format,
                        formats.map(|(format, label)| (format, tr(label))).into(),
                        |options, value| options.format = value,
                        p,
                        cx,
                    )
                    .into_any_element(),
                ];
                if matches!(options.format, Format::Png | Format::Jpeg) {
                    let label = |dpi: u16| {
                        let mut args = FluentArgs::new();
                        args.set("dpi", dpi);
                        (dpi, tr_args("tools-dpi", &args))
                    };
                    how.push(
                        self.choice(
                            key("tools-sharpness"),
                            options.dpi,
                            [96, 150, 300, 600].map(label).into(),
                            |options, value| options.dpi = value,
                            p,
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                if matches!(options.format, Format::Word | Format::PowerPoint) {
                    how.push(quiet("tools-export-hint"));
                }
                how
            }
            Kind::Searchable => Vec::new(),
            Kind::Reduce => vec![
                self.choice(
                    key("tools-quality"),
                    options.smallest,
                    vec![
                        (false, tr("tools-quality-print")),
                        (true, tr("tools-quality-screen")),
                    ],
                    |options, value| options.smallest = value,
                    p,
                    cx,
                )
                .into_any_element(),
            ],
            Kind::Clean => vec![
                self.choice(
                    key("tools-strength"),
                    options.strength,
                    vec![
                        (0, tr("tools-strength-none")),
                        (30, tr("tools-strength-light")),
                        (50, tr("tools-strength-medium")),
                        (80, tr("tools-strength-strong")),
                    ],
                    |options, value| options.strength = value,
                    p,
                    cx,
                )
                .into_any_element(),
                self.check(
                    key("tools-straighten"),
                    options.straighten,
                    |options, value| options.straighten = value,
                    cx,
                )
                .into_any_element(),
                self.check(
                    key("tools-photos"),
                    options.photos,
                    |options, value| options.photos = value,
                    cx,
                )
                .into_any_element(),
            ],
            Kind::Watermark => vec![
                line(
                    tr("tools-watermark-says"),
                    self.field(&fields.watermark, "tools-watermark-says", CONTROL, cx),
                    cx,
                )
                .into_any_element(),
                self.choice(
                    key("tools-strong"),
                    options.strong,
                    vec![
                        (25, tr("tools-strength-light")),
                        (50, tr("tools-strength-medium")),
                        (90, tr("tools-strength-strong")),
                    ],
                    |options, value| options.strong = value,
                    p,
                    cx,
                )
                .into_any_element(),
                self.check(
                    key("tools-diagonal"),
                    options.diagonal,
                    |options, value| options.diagonal = value,
                    cx,
                )
                .into_any_element(),
                self.check(
                    key("tools-behind"),
                    options.behind,
                    |options, value| options.behind = value,
                    cx,
                )
                .into_any_element(),
            ],
            Kind::Bates => vec![
                line(
                    tr("tools-prefix"),
                    self.field(&fields.prefix, "tools-prefix", CONTROL, cx),
                    cx,
                )
                .into_any_element(),
                line(
                    tr("tools-start"),
                    self.field(&fields.start, "tools-start", NUMBER, cx),
                    cx,
                )
                .into_any_element(),
                line(
                    tr("tools-digits-count"),
                    self.field(&fields.digits, "tools-digits-count", NUMBER, cx),
                    cx,
                )
                .into_any_element(),
                self.choice(
                    key("tools-position"),
                    options.position,
                    [
                        "tools-top-left",
                        "tools-top-center",
                        "tools-top-right",
                        "tools-bottom-left",
                        "tools-bottom-center",
                        "tools-bottom-right",
                    ]
                    .into_iter()
                    .map(tr)
                    .enumerate()
                    .collect(),
                    |options, value| options.position = value,
                    p,
                    cx,
                )
                .into_any_element(),
                self.check(
                    key("tools-by-number"),
                    options.by_number,
                    |options, value| options.by_number = value,
                    cx,
                )
                .into_any_element(),
            ],
            Kind::Flatten => vec![
                self.check(
                    key("tools-flatten-comments"),
                    options.comments,
                    |options, value| options.comments = value,
                    cx,
                )
                .into_any_element(),
                self.check(
                    key("tools-flatten-fields"),
                    options.fields,
                    |options, value| options.fields = value,
                    cx,
                )
                .into_any_element(),
            ],
            Kind::Hidden => HIDDEN
                .into_iter()
                .map(|what| {
                    let id = copies::hidden_label(what);
                    let is_chosen = options.hidden.iter().any(|id| id == what.id());
                    let change =
                        move |workspace: &mut Workspace,
                              value: &bool,
                              window: &mut Window,
                              cx: &mut Context<Workspace>| {
                            let value = *value;
                            let change = |options: &mut Options| {
                                options.hidden.retain(|id| id != what.id());
                                if value {
                                    options.hidden.push(what.id().to_owned());
                                }
                            };
                            workspace.tools.change(change, window, cx);
                        };
                    Checkbox::new(id)
                        .label(tr(id))
                        .checked(is_chosen)
                        .disabled(self.busy)
                        .on_change(cx.listener(change))
                        .into_any_element()
                })
                .collect(),
            Kind::Protect => {
                let [open, change] = &fields.passwords;
                let password = |field, label: &'static str| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(metrics::S4)
                        .child(tr(label))
                        .child(
                            input(field, cx)
                                .w_full()
                                .mask_toggle()
                                .disabled(self.busy)
                                .aria_label(tr(label)),
                        )
                        .into_any_element()
                };
                let mut how = vec![
                    password(open, "tools-password-open"),
                    password(change, "tools-password-change"),
                ];
                if !change.read(cx).value().is_empty() {
                    how.push(
                        self.check(
                            key("tools-printing"),
                            options.printing,
                            |options, value| options.printing = value,
                            cx,
                        )
                        .into_any_element(),
                    );
                    how.push(
                        self.check(
                            key("tools-copying"),
                            options.copying,
                            |options, value| options.copying = value,
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                how.push(quiet("tools-protect-hint"));
                how
            }
        }
    }

    fn destination(
        &self,
        fields: &Fields,
        planned: Option<&[Planned]>,
        p: Palette,
        cx: &Context<Workspace>,
    ) -> Div {
        let folder = self.folder();
        let name: SharedString = folder
            .as_deref()
            .map_or_else(|| tr("tools-choose-folder"), |path| file_name(path).into());
        let choose = button("tools-folder", p, cx)
            .w(CONTROL)
            .border(metrics::SEPARATOR)
            .border_color(p.border)
            .bg(p.paper)
            .accessibility_label(tr("tools-choose-folder"))
            .disabled(self.busy)
            .child(
                div()
                    .id("tools-folder-name")
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(metrics::S6)
                    .child(icon(regular::FOLDER, metrics::ICON, p.muted))
                    .child(div().min_w(Pixels::ZERO).truncate().child(name))
                    .when_some(folder.as_deref(), path_hint),
            )
            .on_click(cx.listener(|workspace, _, window, cx| {
                workspace.pick_tool_folder(window, cx);
            }));
        let makes_one = match self.kind {
            Kind::Combine | Kind::Bundle | Kind::Mix => true,
            Kind::Extract => !self.options.each,
            _ => false,
        };
        let opens = self
            .options
            .open
            .unwrap_or(planned.map_or(makes_one, |planned| planned.len() == 1));
        section(tr("tools-where"), p, cx)
            .gap(metrics::S8)
            .child(line(tr("tools-folder"), choose, cx))
            .when(makes_one, |place| {
                let name = self.field(&fields.name, "tools-name", CONTROL, cx);
                place.child(line(tr("tools-name"), name, cx))
            })
            .when(self.makes_folder(), |place| {
                place.child(self.check(
                    key("tools-own-folder"),
                    self.options.own_folder,
                    |options, value| options.own_folder = value,
                    cx,
                ))
            })
            .when(self.kind != Kind::Export, |place| {
                place.child(self.check(
                    key("tools-open-done"),
                    opens,
                    |options, value| options.open = Some(value),
                    cx,
                ))
            })
    }

    fn result(&self, planned: &[Planned], p: Palette) -> Div {
        let more = planned.len().saturating_sub(NAMED);
        let mut args = FluentArgs::new();
        args.set("count", more);
        div()
            .flex()
            .flex_col()
            .gap(metrics::S4)
            .p(metrics::S8)
            .rounded(metrics::RADIUS_CARD)
            .border(metrics::SEPARATOR)
            .border_color(p.border)
            .bg(p.paper)
            .children(planned.iter().take(NAMED).map(|planned| {
                div()
                    .flex()
                    .gap(metrics::S8)
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis_middle()
                            .child(match planned.extension {
                                "" => planned.name.clone(),
                                extension => format!("{}.{extension}", planned.name),
                            }),
                    )
                    .children(planned.pages.map(|pages| {
                        let mut args = FluentArgs::new();
                        args.set("count", pages);
                        div()
                            .flex_shrink_0()
                            .text_color(p.muted)
                            .child(tr_args("tools-page-count", &args))
                    }))
            }))
            .when(more > 0, |list| {
                list.child(
                    div()
                        .text_color(p.muted)
                        .child(tr_args("tools-more", &args)),
                )
            })
    }

    fn run_label(&self, planned: &[Planned]) -> SharedString {
        let mut args = FluentArgs::new();
        args.set("count", planned.len());
        // How many come from a size is not known before.
        let counts = planned.iter().all(|planned| planned.pages.is_some()) && planned.len() > 1;
        let label = match self.kind {
            Kind::Split if counts => "tools-run-split-into",
            Kind::Bundle => "tools-run-bundle",
            Kind::Rotate | Kind::Resize | Kind::Crop if counts => "tools-run-copies",
            Kind::Mix => "tools-run-mix",
            Kind::Extract => "tools-run-extract",
            Kind::Resize => "tools-run-resize",
            kind if counts && kind != Kind::Export => "tools-run-files",
            kind => kind.label(),
        };
        let tool = match self.kind {
            Kind::Resize => "tools-run-resize",
            kind => kind.label(),
        };
        args.set("tool", tr(tool).to_string());
        tr_args(label, &args)
    }

    /// The settings that are saved for this tool, and how to save these.
    fn saved(
        &self,
        fields: &Fields,
        names: Vec<String>,
        p: Palette,
        cx: &Context<Workspace>,
    ) -> Div {
        if self.naming {
            return div()
                .flex()
                .items_center()
                .gap(metrics::S6)
                .child(
                    div().flex_1().min_w(Pixels::ZERO).child(
                        input(&fields.saved, cx)
                            .w_full()
                            .aria_label(tr("tools-saved-name")),
                    ),
                )
                .child(
                    button("tools-save", p, cx)
                        .label_text(tr("tools-save"), cx)
                        .disabled(fields.saved.read(cx).value().trim().is_empty())
                        .on_click(cx.listener(|workspace, _, window, cx| {
                            workspace.save_tool(window, cx);
                        })),
                )
                .child(
                    button("tools-save-cancel", p, cx)
                        .label_text(tr("cancel"), cx)
                        .on_click(cx.listener(|workspace, _, _, cx| {
                            workspace.tools.naming = false;
                            cx.notify();
                        })),
                );
        }
        let chosen = self.chosen.clone();
        let shown = chosen
            .clone()
            .map_or_else(|| tr("tools-saved-none"), Into::into);
        let workspace = cx.weak_entity();
        let act = move |act: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>),
                        name: String| {
            let workspace = workspace.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = workspace.update(cx, |workspace, cx| act(workspace, &name, window, cx));
            }
        };
        let control = select_button(
            key("tools-saved-settings"),
            shown,
            tr("tools-saved-settings"),
            p,
            cx,
        )
        .w(CONTROL)
        .bg(p.paper)
        .disabled(self.busy)
        .dropdown_menu(move |menu, _, _| {
            let menu = names.iter().fold(menu, |menu, name| {
                menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(chosen.as_ref() == Some(name))
                        .on_click(act(Workspace::use_saved_tool, name.clone())),
                )
            });
            let menu = match names.is_empty() {
                true => menu,
                false => menu.separator(),
            };
            let name = chosen.clone().unwrap_or_default();
            let menu = menu.item(PopupMenuItem::new(tr("tools-save-settings")).on_click(act(
                |workspace, name, window, cx| {
                    workspace.tools.naming = true;
                    if let Some(fields) = &workspace.tools.fields {
                        fields.saved.update(cx, |field, cx| {
                            field.set_value(name.to_owned(), window, cx);
                            field.focus(window, cx);
                        });
                    }
                    cx.notify();
                },
                name.clone(),
            )));
            if name.is_empty() {
                return menu;
            }
            let mut args = FluentArgs::new();
            args.set("name", name.clone());
            menu.item(
                PopupMenuItem::new(tr_args("tools-delete-saved", &args))
                    .on_click(act(Workspace::delete_saved_tool, name)),
            )
        });
        line(tr("tools-saved-settings"), control, cx)
    }

    pub(super) fn side(&self, names: Vec<String>, p: Palette, cx: &Context<Workspace>) -> Div {
        let side = div()
            .w(WIDTH)
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(p.panel)
            .border_l(metrics::SEPARATOR)
            .border_color(p.border);
        let Some(fields) = &self.fields else {
            return side;
        };
        let plan = self.plan(cx);
        let planned = plan.as_ref().map_or(&[][..], |(_, planned)| planned);
        let how = self.how(fields, p, cx);
        let body = div()
            .id("tools-options")
            .test_support()
            .absolute()
            .inset(Pixels::ZERO)
            .overflow_y_scroll()
            .track_scroll(self.side.handle())
            .p(metrics::S16)
            .flex()
            .flex_col()
            .gap(metrics::S16)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::S4)
                    .child(
                        div()
                            .text_size(metrics::text_title(cx))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr(self.kind.label())),
                    )
                    .child(div().text_color(p.muted).child(tr(self.kind.about()))),
            )
            .child(self.saved(fields, names, p, cx))
            .children((!how.is_empty()).then(|| {
                section(tr("tools-how"), p, cx)
                    .gap(metrics::S8)
                    .children(how)
            }))
            .child(self.destination(fields, plan.is_ok().then_some(planned), p, cx))
            .child(
                section(tr("tools-what"), p, cx)
                    .gap(metrics::S8)
                    .child(match &plan {
                        Ok(_) => self.result(planned, p),
                        Err(what) => div().text_color(p.muted).child(tr(what)),
                    }),
            );
        let foot = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(metrics::S8)
            .p(metrics::S12)
            .border_t(metrics::SEPARATOR)
            .border_color(p.border)
            .children(self.error.as_ref().map(|error| {
                div()
                    .flex()
                    .items_center()
                    .gap(metrics::S8)
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .text_color(p.markup)
                            .child(error.summary()),
                    )
                    .children(error.details_button("tools-error-details", p, cx))
            }))
            .children(self.outcome.as_ref().map(|outcome| {
                let first = outcome.files.first().cloned();
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(metrics::S4)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics::S6)
                            .child(icon(
                                regular::CHECKMARK_CIRCLE,
                                metrics::ICON,
                                CommandFamily::Green.color(p),
                            ))
                            .child(outcome.message.clone()),
                    )
                    .when(!outcome.notes.is_empty(), |done| {
                        done.child(
                            div()
                                .id("tools-notes")
                                .w_full()
                                .max_h(px(160.))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap(metrics::S4)
                                .text_size(metrics::text_small(cx))
                                .text_color(p.muted)
                                .children(outcome.notes.iter().cloned()),
                        )
                    })
                    .children(first.map(|path| {
                        button("tools-reveal", p, cx)
                            .label_text(shell::workspace::reveal_label(), cx)
                            .on_click(cx.listener(move |workspace, _, _, cx| {
                                shell::workspace::Workspace::reveal_path_on_disk(
                                    workspace, &path, cx,
                                );
                            }))
                    }))
            }))
            .child(
                primary_button("tools-run", p, cx)
                    .w_full()
                    .label_text(
                        match self.busy {
                            true => match self.work.percent() {
                                Some(percent) => {
                                    let mut args = FluentArgs::new();
                                    args.set("percent", percent);
                                    tr_args("tools-working-percent", &args)
                                }
                                None => tr("tools-working"),
                            },
                            false => self.run_label(planned),
                        },
                        cx,
                    )
                    .disabled(self.busy || plan.is_err())
                    .on_click(cx.listener(|workspace, _, _, cx| workspace.run_tool(cx))),
            )
            .when(self.busy, |foot| {
                foot.child(
                    button("tools-stop", p, cx)
                        .w_full()
                        .label_text(tr("cancel"), cx)
                        .disabled(self.work.cancel.is_cancelled())
                        .on_click(cx.listener(|workspace, _, _, cx| {
                            workspace.tools.work.cancel.cancel();
                            cx.notify();
                        })),
                )
            });
        side.child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .child(body)
                .child(self.side.overlay()),
        )
        .child(foot)
    }
}

impl Workspace {
    /// The list of the tools, at the left.
    pub(in crate::workspace) fn tools_panel(&self, p: Palette, cx: &Context<Self>) -> AnyElement {
        let is_open = self.screens.active == Some(Screen::Tools);
        let groups = [
            (
                key("tools-make-one"),
                &[Kind::Combine, Kind::Bundle, Kind::Mix][..],
            ),
            (key("tools-make-several"), &[Kind::Split, Kind::Extract]),
            (
                key("tools-change"),
                &[Kind::Rotate, Kind::Resize, Kind::Crop, Kind::Clean],
            ),
            (
                key("tools-convert"),
                &[Kind::Export, Kind::Searchable, Kind::Reduce],
            ),
            (
                key("tools-finish"),
                &[
                    Kind::Watermark,
                    Kind::Bates,
                    Kind::Flatten,
                    Kind::Hidden,
                    Kind::Protect,
                ],
            ),
        ];
        let tool = |kind: &Kind| {
            let kind = *kind;
            let is_front = is_open && self.tools.kind() == kind;
            button(SharedString::from(kind.label()), p, cx)
                .w_full()
                .h(metrics::row(cx) + metrics::S4)
                .justify_start()
                .accessibility_label(tr(kind.label()))
                .selected(is_front)
                .toggled(is_front)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(metrics::S8)
                        .text_size(metrics::text(cx))
                        .child(shell::widgets::picture(
                            kind.sign(p),
                            metrics::RAIL_ICON,
                            cx,
                        ))
                        .child(tr(kind.label())),
                )
                .on_click(cx.listener(move |workspace, _, window, cx| {
                    workspace.choose_tool(kind, window, cx);
                }))
        };
        div()
            .id("tools-list")
            .flex_1()
            .min_h(Pixels::ZERO)
            .overflow_y_scroll()
            .px(metrics::S8)
            .pb(metrics::S12)
            .flex()
            .flex_col()
            .gap(metrics::S12)
            .children(groups.map(|(title, kinds)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::S2)
                    .child(
                        div()
                            .px(metrics::S8)
                            .py(metrics::S4)
                            .text_size(metrics::text_small(cx))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.muted)
                            .child(tr(title)),
                    )
                    .children(kinds.iter().map(tool))
            }))
            .into_any_element()
    }
}
