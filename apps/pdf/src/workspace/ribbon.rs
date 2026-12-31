use gpui_kit::component::{
    Disableable, Selectable, Side,
    button::Button,
    menu::{PopupMenu, PopupMenuItem},
};
use shell::{
    panels::{SidebarSide, arrangement::MovablePanel as _, end_button},
    ribbon::{Ends, RibbonFrame, RibbonRow, RibbonTab, after, ribbon_end},
    settings_view::SettingsWorkspace as _,
    workspace::view_switcher,
};

use super::{
    dialogs::{CropPages, ReduceFileSize, ReplacePages, ResizePages, SavePdfA},
    editing::{PageCommand, history_caption},
    searchable::MakeSearchable,
    *,
};
use crate::{
    reader::PageMode,
    settings::Settings,
    tool::{CommentTool, Tool},
};

actions!(
    pdf,
    [
        HomeRibbon,
        OrganizeRibbon,
        CommentRibbon,
        EditRibbon,
        ProtectRibbon,
        ViewRibbon,
        ToggleRibbon,
        PrintPdf,
        RotateClockwise,
        RotateCounterclockwise,
        DeletePage,
        MovePageUp,
        MovePageDown,
        BlankPage,
        InsertPages,
        DuplicatePages,
        ReversePages,
        ShowSign,
        AddNote,
        HighlightMarkup,
        Rectangle,
        EditText,
        MarkRedaction,
        Bates,
        Continuous,
        SinglePage,
        TwoPages,
        Comments,
        Agent
    ]
);

pub(crate) use PrintPdf as Print;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ribbon {
    Home,
    Organize,
    Comment,
    Edit,
    Protect,
    View,
}

impl Ribbon {
    pub(super) const ALL: [Self; 6] = [
        Self::Home,
        Self::Organize,
        Self::Comment,
        Self::Edit,
        Self::Protect,
        Self::View,
    ];
}

pub(super) struct Control {
    pub key: &'static str,
    glyph: &'static str,
    family: CommandFamily,
    pub action: Box<dyn Action>,
    pub enabled: bool,
    caption: Option<SharedString>,
}

impl Control {
    pub fn label(&self) -> SharedString {
        self.caption.clone().unwrap_or_else(|| tr(self.key))
    }

    fn page_tool(&self) -> Option<Tool> {
        match self.key {
            "pdf-select-text" => Some(Tool::EditText),
            "pdf-mark-redaction" => Some(Tool::Redact),
            _ => None,
        }
    }

    fn element(
        &self,
        p: Palette,
        active: Tool,
        is_short: bool,
        workspace: &WeakEntity<Workspace>,
        cx: &App,
    ) -> AnyElement {
        let control = command_control(self.key, self.action.boxed_clone(), p, cx)
            .h(metrics::control_small(cx))
            .px(metrics::CONTROL_PAD)
            .disabled(!self.enabled);
        let control = if let Some(tool) = self.page_tool() {
            let workspace = workspace.clone();
            control
                .selected(active == tool)
                .on_click(move |event, window, cx| {
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.choose_ribbon_tool(
                            tool,
                            shell::interaction::locks_tool(event),
                            window,
                            cx,
                        );
                    });
                })
        } else {
            control
        };
        control
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics::ICON_GAP)
                    .text_size(metrics::text_small(cx))
                    .child(
                        CommandIcon::new(self.glyph, self.family, p).render(metrics::RIBBON_ICON),
                    )
                    .when(!is_short, |row| row.child(self.label())),
            )
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum CommentControl {
    Tool(CommentTool),
    Menu(&'static str, &'static str, &'static [CommentTool]),
    Panel,
}

fn small(label: SharedString, cx: &App) -> gpui_kit::Div {
    div().text_size(metrics::text_small(cx)).child(label)
}

const COMMENT_GROUPS: &[&[CommentControl]] = {
    use CommentControl::*;
    use pdfcraft_engine::Markup;
    &[
        &[Tool(CommentTool::Note)],
        &[
            Tool(CommentTool::Markup(Markup::Highlight)),
            Tool(CommentTool::Markup(Markup::Underline)),
            Tool(CommentTool::Markup(Markup::StrikeOut)),
        ],
        &[Menu(
            key("comment-shapes"),
            regular::SHAPES,
            &CommentTool::SHAPES,
        )],
        &[Tool(CommentTool::TextBox)],
        &[Menu(
            key("stamp-tool"),
            regular::STAMP,
            &CommentTool::STAMPS,
        )],
        &[Panel],
    ]
};

#[derive(Clone)]
struct CommentControls {
    workspace: WeakEntity<Workspace>,
    palette: Palette,
    active: Option<CommentTool>,
    locked: bool,
    can_annotate: bool,
    has_document: bool,
}

impl CommentControls {
    fn choose(&self, tool: CommentTool, lock: bool, window: &mut Window, cx: &mut App) {
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.choose_ribbon_tool(Tool::Comment(tool), lock, window, cx);
        });
    }

    fn caption(&self, label: &'static str, active: bool) -> SharedString {
        let label = tr(label);
        if active && self.locked {
            let mut args = FluentArgs::new();
            args.set("tool", label.as_ref());
            tr_args("comment-tool-locked-label", &args)
        } else {
            label
        }
    }

    fn control_button(
        &self,
        id: &'static str,
        label: &'static str,
        glyph: CommandIcon,
        active: bool,
        is_short: bool,
        cx: &App,
    ) -> gpui_kit::component::button::Button {
        let p = self.palette;
        let caption = self.caption(label, active);
        button(id, p, cx)
            .h(metrics::control_small(cx))
            .px(metrics::CONTROL_PAD)
            .child(glyph.render(metrics::RIBBON_ICON))
            .when(!is_short, |button| button.child(small(tr(label), cx)))
            .accessibility_label(caption.clone())
            .tooltip(caption)
            .selected(active)
            .toggled(active)
            .disabled(!self.can_annotate)
            .when(active && self.locked, |button| {
                button.child(icon(
                    regular::LOCK_CLOSED,
                    metrics::SMALL_ICON,
                    p.accent_ink,
                ))
            })
    }

    fn render(&self, control: CommentControl, is_short: bool, cx: &App) -> AnyElement {
        let p = self.palette;
        match control {
            CommentControl::Tool(tool) => {
                let active = self.active == Some(tool);
                let label = tool.label();
                let ribbon = self.clone();
                self.control_button(label, label, tool.icon(p), active, is_short, cx)
                    .when_some(markup_swatch(tool), |button, color| {
                        button.child(
                            div()
                                .w(metrics::S12)
                                .h(metrics::S6)
                                .rounded(metrics::RADIUS)
                                .border(metrics::SEPARATOR)
                                .border_color(p.border)
                                .bg(color),
                        )
                    })
                    .on_click(move |event, window, cx| {
                        ribbon.choose(tool, shell::interaction::locks_tool(event), window, cx);
                    })
                    .into_any_element()
            }
            CommentControl::Menu(label, glyph, tools) => {
                let active = self.active.filter(|tool| tools.contains(tool));
                let ribbon = self.clone();
                let control = self
                    .control_button(
                        label,
                        active.map_or(label, CommentTool::label),
                        active.map_or_else(
                            || CommandIcon::new(glyph, CommandFamily::Neutral, p),
                            |tool| tool.icon(p),
                        ),
                        active.is_some(),
                        is_short,
                        cx,
                    )
                    .child(icon(regular::CHEVRON_DOWN, metrics::SMALL_ICON, p.muted));
                shell::ribbon::dropdown(control, label, Anchor::TopLeft, cx, move |menu, _, _| {
                    ribbon.tool_menu(menu, tools)
                })
            }
            CommentControl::Panel => command_control("comments", Box::new(Comments), p, cx)
                .h(metrics::control_small(cx))
                .px(metrics::CONTROL_PAD)
                .child(
                    CommandIcon::new(regular::PANEL_RIGHT, CommandFamily::Neutral, p)
                        .render(metrics::RIBBON_ICON),
                )
                .when(!is_short, |button| button.child(small(tr("comments"), cx)))
                .disabled(!self.has_document)
                .into_any_element(),
        }
    }

    fn menu_item(&self, tool: CommentTool) -> PopupMenuItem {
        let active = self.active == Some(tool);
        let ribbon = self.clone();
        PopupMenuItem::new(self.caption(tool.label(), active))
            .icon(tool.icon(self.palette).menu())
            .checked(active)
            .disabled(!self.can_annotate)
            .on_click(move |event, window, cx| {
                ribbon.choose(tool, shell::interaction::locks_tool(event), window, cx);
            })
    }

    fn tool_menu(&self, menu: PopupMenu, tools: &'static [CommentTool]) -> PopupMenu {
        let menu = tools
            .iter()
            .fold(menu.check_side(Side::Right), |menu, &tool| {
                menu.item(self.menu_item(tool))
            });
        if let Some(tool) = self.active.filter(|tool| tools.contains(tool))
            && !self.locked
        {
            // Menus dismiss after the first click. Offer the same lock here.
            let ribbon = self.clone();
            menu.separator().item(
                PopupMenuItem::new(tr("comment-keep-tool-active"))
                    .icon(
                        CommandIcon::new(
                            regular::LOCK_CLOSED,
                            CommandFamily::Neutral,
                            self.palette,
                        )
                        .menu(),
                    )
                    .on_click(move |_, window, cx| ribbon.choose(tool, true, window, cx)),
            )
        } else {
            menu
        }
    }

    fn overflow(
        &self,
        control: CommentControl,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        match control {
            CommentControl::Tool(tool) => menu.item(self.menu_item(tool)),
            CommentControl::Menu(label, glyph, tools) => {
                let ribbon = self.clone();
                menu.submenu_with_icon(
                    Some(CommandIcon::new(glyph, CommandFamily::Neutral, self.palette).menu()),
                    tr(label),
                    window,
                    cx,
                    move |menu, _, _| ribbon.tool_menu(menu, tools),
                )
            }
            CommentControl::Panel => menu.item(
                PopupMenuItem::new(tr("comments"))
                    .icon(
                        CommandIcon::new(
                            regular::PANEL_RIGHT,
                            CommandFamily::Neutral,
                            self.palette,
                        )
                        .menu(),
                    )
                    .disabled(!self.has_document)
                    .action(Box::new(Comments)),
            ),
        }
    }
}

fn markup_swatch(tool: CommentTool) -> Option<Hsla> {
    let CommentTool::Markup(kind) = tool else {
        return None;
    };
    let [r, g, b] = pdfcraft_engine::Style::default_for(&pdfcraft_engine::Shape::TextMarkup {
        kind,
        quads: Vec::new(),
    })
    .color
    .map(|channel| channel as f32);
    Some(Rgba { r, g, b, a: 1. }.into())
}

fn tabs() -> [(Ribbon, &'static str, Box<dyn Action>); 6] {
    [
        (Ribbon::Home, key("home"), Box::new(HomeRibbon)),
        (
            Ribbon::Organize,
            key("organize-tab"),
            Box::new(OrganizeRibbon),
        ),
        (Ribbon::Comment, key("comment-tab"), Box::new(CommentRibbon)),
        (Ribbon::Edit, key("edit-menu"), Box::new(EditRibbon)),
        (
            Ribbon::Protect,
            key("pdf-protect-tab"),
            Box::new(ProtectRibbon),
        ),
        (Ribbon::View, key("view-menu"), Box::new(ViewRibbon)),
    ]
}

fn modes() -> [(PageMode, &'static str, &'static str, Box<dyn Action>); 3] {
    [
        (
            PageMode::Continuous,
            key("continuous"),
            regular::DOCUMENT_MULTIPLE,
            Box::new(Continuous),
        ),
        (
            PageMode::Single,
            key("single-page"),
            regular::DOCUMENT,
            Box::new(SinglePage),
        ),
        (
            PageMode::TwoPages,
            key("two-pages"),
            regular::WINDOW_MULTIPLE,
            Box::new(TwoPages),
        ),
    ]
}

impl Workspace {
    /// How the pages of the document in front are laid out.
    pub(super) fn view_controls(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let mut documents = self.documents.iter();
        let document = documents.find(|doc| Some(doc.id) == self.active)?;
        let mode = document.reader.mode();
        let modes = modes().into_iter().map(|(value, key, glyph, action)| {
            let control = command_control(key, action, p, cx);
            (control, glyph, mode == value)
        });
        Some(view_switcher(modes, p).into_any_element())
    }

    /// What is at the ends of the ribbon, or of the row that is there without one.
    pub(super) fn ribbon_ends(&self, has_ribbon: bool, p: Palette, cx: &Context<Self>) -> Ends {
        let collapsed = cx.global::<Settings>().ribbon_collapsed;
        let (label, glyph) = match collapsed {
            true => (key("expand-ribbon"), regular::CHEVRON_DOWN),
            false => (key("collapse-ribbon"), regular::CHEVRON_UP),
        };
        let fold = has_ribbon.then(|| {
            let control = command_control(label, Box::new(ToggleRibbon), p, cx);
            end_button(control, glyph, p, cx).toggled(!collapsed)
        });
        let agent = self.panel_control(Panel::Agent, "ribbon-agent", p, cx);
        let is_open = self.panel_visible(Panel::Agent, cx);
        let agent = end_button(agent, Panel::Agent.glyph(), p, cx)
            .selected(is_open)
            .toggled(is_open)
            .when(is_open, |button| button.bg(p.rail_active));
        let end = |side, first: Option<Button>| {
            let buttons = first.into_iter().chain([self.side_toggle(side, p, cx)]);
            Some(ribbon_end(side, buttons, collapsed || !has_ribbon, p))
        };
        Ends {
            left: end(SidebarSide::Left, Some(agent)),
            right: end(SidebarSide::Right, fold),
        }
    }

    pub(super) fn ribbon(&self, p: Palette, cx: &Context<Self>) -> AnyElement {
        let settings = cx.global::<Settings>();
        let active = self.window_state.ribbon;
        let collapsed = settings.ribbon_collapsed;
        let workspace = cx.weak_entity();
        RibbonFrame {
            tabs: tabs()
                .into_iter()
                .map(|(tab, key, action)| RibbonTab {
                    id: tab as usize,
                    label: tr(key),
                    action,
                    is_passing: false,
                })
                .collect(),
            active: active as usize,
            hovered: self.window_state.ribbon_hover,
            tabs_fit: self.window_state.ribbon_fit.clone(),
            on_hover: Rc::new(move |tab, hovering, _, cx| {
                let _ = workspace.update(cx, |workspace, cx| {
                    let hover = &mut workspace.window_state.ribbon_hover;
                    if hovering {
                        *hover = Some(tab);
                    } else if *hover == Some(tab) {
                        *hover = None;
                    }
                    cx.notify();
                });
            }),
            color: p.accent_ink,
            controls: self.page_controls(p, cx),
            ends: self.ribbon_ends(true, p, cx),
            row: (!collapsed).then(|| self.ribbon_row(active, p, cx)),
        }
        .render(p, cx)
    }

    pub(super) fn ribbon_controls(&self, active: Ribbon) -> Vec<Vec<Control>> {
        use CommandFamily::*;
        use regular::*;
        let document = self.active.and_then(|id| self.session.get(id));
        let count = document.map_or(0, |doc| doc.info.pages.len());
        let page = self.current_page().unwrap_or(0);
        let edit = document.is_some_and(|doc| doc.allows_assembly()) && page < count;
        let annotation = document.is_some_and(|doc| doc.allows_annotation());
        let content = document.is_some_and(|doc| doc.allows_modification());
        let organized = document.and_then(|doc| self.organizer.pages(doc));
        let selected = organized.map_or(1, |pages| pages.len());
        let first = organized
            .and_then(|pages| pages.first().copied())
            .unwrap_or(page);
        let last = organized
            .and_then(|pages| pages.last().copied())
            .unwrap_or(page);
        let c = |key, glyph, family, action: Box<dyn Action>, enabled| Control {
            key,
            glyph,
            family,
            action,
            enabled,
            caption: None,
        };
        let mut groups = match active {
            Ribbon::Home => vec![
                vec![
                    c(
                        key("open-pdf"),
                        DOCUMENT_ARROW_LEFT,
                        Blue,
                        Box::new(OpenFile),
                        true,
                    ),
                    c(
                        key("save-pdf"),
                        SAVE,
                        Blue,
                        Box::new(Save),
                        document.is_some_and(|doc| doc.dirty),
                    ),
                    c(key("print"), PRINT, Blue, Box::new(PrintPdf), count != 0),
                ],
                vec![c(
                    key("pdf-sign"),
                    INK_STROKE,
                    Blue,
                    Box::new(ShowSign),
                    document.is_some(),
                )],
                vec![
                    c(
                        key("zoom-in"),
                        ZOOM_IN,
                        Neutral,
                        Box::new(ZoomIn),
                        count != 0,
                    ),
                    c(
                        key("zoom-out"),
                        ZOOM_OUT,
                        Neutral,
                        Box::new(ZoomOut),
                        count != 0,
                    ),
                    c(
                        key("fit-width"),
                        ARROW_FIT,
                        Neutral,
                        Box::new(FitWidth),
                        count != 0,
                    ),
                ],
                vec![
                    c(
                        key("rotate-clockwise"),
                        ROTATE_RIGHT,
                        Blue,
                        Box::new(RotateClockwise),
                        edit,
                    ),
                    c(
                        key("rotate-counterclockwise"),
                        ROTATE_LEFT,
                        Blue,
                        Box::new(RotateCounterclockwise),
                        edit,
                    ),
                ],
                vec![
                    c(
                        "compare-with",
                        DOCUMENT_MULTIPLE,
                        Neutral,
                        Box::new(CompareWith),
                        self.can_compare(),
                    ),
                    c(
                        key("pdf-make-searchable"),
                        DOCUMENT_TEXT,
                        Blue,
                        Box::new(MakeSearchable),
                        self.can_make_searchable(),
                    ),
                ],
                vec![
                    c(
                        key("pdf-reduce-file-size"),
                        ARROW_DOWN,
                        Green,
                        Box::new(ReduceFileSize),
                        document.is_some() && self.can_reduce_file_size(),
                    ),
                    c(
                        key("pdf-save-pdfa"),
                        DOCUMENT_PDF,
                        Green,
                        Box::new(SavePdfA),
                        document.is_some() && self.can_save_pdfa(),
                    ),
                ],
            ],
            Ribbon::Organize => vec![
                vec![
                    c(
                        key("insert-pages-from-file"),
                        ARROW_IMPORT,
                        Green,
                        Box::new(InsertPages),
                        edit && selected > 0,
                    ),
                    c(
                        key("replace-now"),
                        ARROW_SWAP,
                        Green,
                        Box::new(ReplacePages),
                        edit && selected > 0,
                    ),
                    c(
                        key("crop-now"),
                        CROP,
                        Blue,
                        Box::new(CropPages),
                        edit && selected > 0,
                    ),
                    c(
                        key("resize-now"),
                        EXPAND,
                        Blue,
                        Box::new(ResizePages),
                        content && annotation && selected > 0,
                    ),
                ],
                vec![
                    c(
                        key("insert-blank-page"),
                        DOCUMENT_ADD,
                        Green,
                        Box::new(BlankPage),
                        edit && selected > 0,
                    ),
                    c(
                        key("delete-page"),
                        DELETE,
                        Red,
                        Box::new(DeletePage),
                        edit && (1..count).contains(&selected),
                    ),
                    c(
                        key("duplicate-pages"),
                        DOCUMENT_MULTIPLE,
                        Blue,
                        Box::new(DuplicatePages),
                        edit && selected > 0,
                    ),
                    c(
                        key("rotate-clockwise"),
                        ROTATE_RIGHT,
                        Blue,
                        Box::new(RotateClockwise),
                        edit && selected > 0,
                    ),
                    c(
                        key("rotate-counterclockwise"),
                        ROTATE_LEFT,
                        Blue,
                        Box::new(RotateCounterclockwise),
                        edit && selected > 0,
                    ),
                ],
                vec![
                    c(
                        key("move-page-up"),
                        ARROW_UP,
                        Blue,
                        Box::new(MovePageUp),
                        edit && selected == 1 && first > 0,
                    ),
                    c(
                        key("move-page-down"),
                        ARROW_DOWN,
                        Blue,
                        Box::new(MovePageDown),
                        edit && selected == 1 && last + 1 < count,
                    ),
                    c(
                        key("reverse-pages"),
                        ARRANGE,
                        Blue,
                        Box::new(ReversePages),
                        edit && count > 1,
                    ),
                ],
            ],
            Ribbon::Comment => vec![
                vec![
                    c(
                        key("add-pdf-note"),
                        COMMENT,
                        Green,
                        Box::new(AddNote),
                        annotation,
                    ),
                    c(
                        key("highlight-text"),
                        HIGHLIGHT,
                        Orange,
                        Box::new(HighlightMarkup),
                        annotation,
                    ),
                    c(
                        key("draw-rectangle"),
                        SQUARE,
                        Green,
                        Box::new(Rectangle),
                        annotation,
                    ),
                ],
                vec![c(
                    key("comments"),
                    COMMENT,
                    Neutral,
                    Box::new(Comments),
                    document.is_some(),
                )],
            ],
            Ribbon::Edit => vec![
                vec![
                    c(
                        key("undo-pdf"),
                        ARROW_UNDO,
                        Neutral,
                        Box::new(Undo),
                        document.is_some_and(|doc| doc.undo_label().is_some()),
                    ),
                    c(
                        key("redo-pdf"),
                        ARROW_REDO,
                        Neutral,
                        Box::new(Redo),
                        document.is_some_and(|doc| doc.redo_label().is_some()),
                    ),
                ],
                vec![
                    c(
                        key("pdf-select-text"),
                        EDIT,
                        Blue,
                        Box::new(EditText),
                        content,
                    ),
                    c(
                        key("pdf-mark-redaction"),
                        SQUARE,
                        Red,
                        Box::new(MarkRedaction),
                        annotation,
                    ),
                    c(
                        key("pdf-bates-numbering"),
                        NUMBER_SYMBOL,
                        Blue,
                        Box::new(Bates),
                        content,
                    ),
                ],
            ],
            Ribbon::Protect => vec![vec![
                c(
                    key("pdf-sign"),
                    INK_STROKE,
                    Blue,
                    Box::new(ShowSign),
                    document.is_some(),
                ),
                c(
                    key("pdf-mark-redaction"),
                    SQUARE,
                    Red,
                    Box::new(MarkRedaction),
                    annotation,
                ),
                c(
                    key("pdf-bates-numbering"),
                    NUMBER_SYMBOL,
                    Blue,
                    Box::new(Bates),
                    content,
                ),
            ]],
            Ribbon::View => vec![
                modes()
                    .map(|(_, key, glyph, action)| c(key, glyph, Neutral, action, count != 0))
                    .into(),
                vec![
                    c(
                        key("actual-size"),
                        PERCENT,
                        Neutral,
                        Box::new(ActualSize),
                        count != 0,
                    ),
                    c(
                        key("fit-page"),
                        DOCUMENT_MARGINS,
                        Neutral,
                        Box::new(FitPage),
                        count != 0,
                    ),
                    c(
                        key("fit-width"),
                        ARROW_FIT,
                        Neutral,
                        Box::new(FitWidth),
                        count != 0,
                    ),
                ],
                vec![c(
                    key("rotate-view"),
                    ROTATE_RIGHT,
                    Neutral,
                    Box::new(RotateView),
                    count != 0,
                )],
                vec![
                    c(
                        key("settings"),
                        SETTINGS,
                        Neutral,
                        Box::new(ShowSettings),
                        true,
                    ),
                    c(key("agent"), CHAT_SPARKLE, Neutral, Box::new(Agent), true),
                ],
            ],
        };
        if active == Ribbon::Edit
            && let Some(document) = document
        {
            groups[0][0].caption = Some(history_caption(document.undo_label(), false));
            groups[0][1].caption = Some(history_caption(document.redo_label(), true));
        }
        groups
    }

    fn ribbon_row(&self, active: Ribbon, p: Palette, cx: &Context<Self>) -> RibbonRow {
        if active == Ribbon::Comment {
            return self.comment_ribbon_row(p, cx);
        }
        let workspace = cx.weak_entity();
        let tool = self.tool;
        let groups = Rc::new(self.ribbon_controls(active));
        RibbonRow {
            id: active as usize,
            groups: Box::new({
                let groups = groups.clone();
                move |is_short, cx| {
                    groups
                        .iter()
                        .map(|group| {
                            group
                                .iter()
                                .map(|control| control.element(p, tool, is_short, &workspace, cx))
                                .collect()
                        })
                        .collect()
                }
            }),
            control_ids: None,
            overflow_menu: Rc::new(move |shown, menu, _, _| {
                after(&groups, shown).into_iter().fold(menu, |menu, group| {
                    group.iter().fold(menu.separator(), |menu, control| {
                        menu.item(
                            PopupMenuItem::new(control.label())
                                .icon(CommandIcon::new(control.glyph, control.family, p).menu())
                                .disabled(!control.enabled)
                                .action(control.action.boxed_clone()),
                        )
                    })
                })
            }),
            palette: p,
        }
    }

    fn comment_ribbon_row(&self, p: Palette, cx: &Context<Self>) -> RibbonRow {
        let document = self.active.and_then(|id| self.session.get(id));
        let ribbon = CommentControls {
            workspace: cx.weak_entity(),
            palette: p,
            active: match self.tool {
                Tool::Comment(tool) => Some(tool),
                _ => None,
            },
            locked: self.tool_locked,
            can_annotate: document.is_some_and(|doc| doc.allows_annotation()),
            has_document: document.is_some(),
        };
        RibbonRow {
            id: Ribbon::Comment as usize,
            groups: Box::new({
                let ribbon = ribbon.clone();
                move |is_short, cx| {
                    COMMENT_GROUPS
                        .iter()
                        .map(|group| {
                            group
                                .iter()
                                .map(|&control| ribbon.render(control, is_short, cx))
                                .collect()
                        })
                        .collect()
                }
            }),
            control_ids: None,
            overflow_menu: Rc::new(move |shown, menu, window, cx| {
                let menu = menu.check_side(Side::Right);
                after(COMMENT_GROUPS, shown)
                    .into_iter()
                    .fold(menu, |menu, group| {
                        group.iter().fold(menu.separator(), |menu, &control| {
                            ribbon.overflow(control, menu, window, cx)
                        })
                    })
            }),
            palette: p,
        }
    }

    fn choose_ribbon_tool(
        &mut self,
        tool: Tool,
        lock: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tool {
            Tool::Comment(CommentTool::Rectangle) if !lock && self.area_selected() => {
                self.add_rectangle(cx)
            }
            Tool::Comment(mode) => self.choose_comment_tool(mode, lock, window, cx),
            Tool::EditText => {
                self.show_panel(Panel::Edit, window, cx);
                self.edit_selected_text(lock, window, cx);
            }
            Tool::Redact => {
                let panel = if self.window_state.ribbon == Ribbon::Protect {
                    Panel::Protect
                } else {
                    Panel::Edit
                };
                self.show_panel(panel, window, cx);
                self.choose_redaction(lock, window, cx);
            }
            _ => {}
        }
    }

    fn area_selected(&self) -> bool {
        self.active
            .and_then(|id| self.documents.get_id(id))
            .and_then(|tab| tab.reader.selection())
            .is_some_and(|region| {
                region.start[0] != region.end[0] && region.start[1] != region.end[1]
            })
    }

    fn select_ribbon(&mut self, ribbon: Ribbon, window: &Window, cx: &mut Context<Self>) {
        self.window_state.ribbon = ribbon;
        if ribbon == Ribbon::Protect {
            self.show_panel(Panel::Protect, window, cx);
        }
        if cx.global::<Settings>().ribbon_collapsed {
            self.change_settings(|settings| settings.ribbon_collapsed = false, window, cx);
        }
        cx.notify();
    }

    fn page_mode(&mut self, mode: PageMode, cx: &mut Context<Self>) {
        if let Some(tab) = self
            .documents
            .iter_mut()
            .find(|doc| Some(doc.id) == self.active)
        {
            tab.reader.set_mode(mode);
            cx.notify();
        }
    }

    pub(super) fn ribbon_bindings(root: Div, cx: &Context<Self>) -> Div {
        macro_rules! tabs {
            ($root:expr, $($action:ident => $tab:ident),*) => {
                $root$(.on_command(cx.listener(|workspace, _: &$action, window, cx| workspace.select_ribbon(Ribbon::$tab, window, cx))))*
            };
        }
        macro_rules! pages {
            ($root:expr, $($action:ident => $page:ident),*) => {
                $root$(.on_command(cx.listener(|workspace, _: &$action, window, cx| workspace.organize(PageCommand::$page, window, cx))))*
            };
        }
        let root = tabs!(root, HomeRibbon => Home, OrganizeRibbon => Organize, CommentRibbon => Comment, EditRibbon => Edit, ProtectRibbon => Protect, ViewRibbon => View);
        let root = pages!(root, RotateClockwise => Clockwise, RotateCounterclockwise => Counterclockwise,
            DeletePage => Delete, MovePageUp => MoveUp, MovePageDown => MoveDown, BlankPage => Blank, InsertPages => FromFile,
            DuplicatePages => Duplicate, ReversePages => Reverse);
        root.on_command(cx.listener(|workspace, _: &ToggleRibbon, window, cx| {
            workspace.change_settings(
                |settings| settings.ribbon_collapsed = !settings.ribbon_collapsed,
                window,
                cx,
            );
            cx.notify();
        }))
        .on_command(cx.listener(|workspace, _: &PrintPdf, window, cx| workspace.print(window, cx)))
        .on_command(cx.listener(|workspace, _: &ShowSign, window, cx| {
            workspace.open_panel(Panel::Sign, window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &AddNote, window, cx| {
            workspace.choose_comment_tool(CommentTool::Note, false, window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &HighlightMarkup, window, cx| {
            workspace.choose_comment_tool(
                CommentTool::Markup(pdfcraft_engine::Markup::Highlight),
                false,
                window,
                cx,
            );
        }))
        .on_command(cx.listener(|workspace, _: &Rectangle, window, cx| {
            workspace.choose_ribbon_tool(Tool::Comment(CommentTool::Rectangle), false, window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &Comments, window, cx| {
            workspace.click_panel(Panel::Comments, window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &Agent, window, cx| {
            workspace.click_panel(Panel::Agent, window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &EditText, window, cx| {
            workspace.choose_ribbon_tool(Tool::EditText, false, window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &MarkRedaction, window, cx| {
            workspace.choose_ribbon_tool(Tool::Redact, false, window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &Bates, window, cx| {
            let panel = if workspace.window_state.ribbon == Ribbon::Protect {
                Panel::Protect
            } else {
                Panel::Edit
            };
            workspace.show_panel(panel, window, cx);
            workspace.start_bates(window, cx);
        }))
        .on_command(cx.listener(|workspace, _: &Continuous, _, cx| {
            workspace.page_mode(PageMode::Continuous, cx)
        }))
        .on_command(
            cx.listener(|workspace, _: &SinglePage, _, cx| {
                workspace.page_mode(PageMode::Single, cx)
            }),
        )
        .on_command(
            cx.listener(|workspace, _: &TwoPages, _, cx| {
                workspace.page_mode(PageMode::TwoPages, cx)
            }),
        )
    }
}
