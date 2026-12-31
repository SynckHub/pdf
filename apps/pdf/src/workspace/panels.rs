//! The panels beside the page, on the side and in the order the user wants.
use gpui_kit::component::button::Button;
use serde::{Deserialize, Serialize};
use shell::{
    panels::{
        Columns, Sidebar, SidebarSide,
        arrangement::{
            Arranged, Arrangement, MovablePanel, closed_side, panel_landing, panel_rail,
        },
        panel_header, rail_button, working_dot,
    },
    settings_view::SettingsWorkspace as _,
};

use super::{navigation::Thumbnails, *};
use crate::settings::Settings;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Panel {
    Explorer,
    Search,
    Tools,
    Agent,
    Thumbnails,
    Bookmarks,
    Comments,
    Forms,
    Sign,
    Signatures,
    Edit,
    Protect,
    Changes,
}

impl MovablePanel for Panel {
    const APART: Option<Self> = Some(Self::Agent);
    const LEFT: &'static [Self] = &[
        Self::Explorer,
        Self::Search,
        Self::Tools,
        Self::Thumbnails,
        Self::Bookmarks,
    ];
    const RIGHT: &'static [Self] = &[
        Self::Comments,
        Self::Forms,
        Self::Sign,
        Self::Signatures,
        Self::Edit,
        Self::Protect,
        Self::Changes,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Explorer => "panel-explorer",
            Self::Search => "panel-search",
            Self::Tools => "panel-tools",
            Self::Agent => "panel-agent",
            Self::Thumbnails => "panel-thumbnails",
            Self::Bookmarks => "panel-bookmarks",
            Self::Comments => "panel-comments",
            Self::Forms => "panel-forms",
            Self::Sign => "panel-sign",
            Self::Signatures => "panel-signatures",
            Self::Edit => "panel-edit",
            Self::Protect => "panel-protect",
            Self::Changes => "panel-changes",
        }
    }

    fn label(self) -> SharedString {
        tr(match self {
            Self::Explorer => "explorer",
            Self::Search => "search",
            Self::Tools => "tools",
            Self::Agent => "agent",
            Self::Thumbnails => "thumbnails",
            Self::Bookmarks => "bookmarks",
            Self::Comments => "comments",
            Self::Forms => "pdf-form-fields",
            Self::Sign => "pdf-sign",
            Self::Signatures => "pdf-signatures",
            Self::Edit => "pdf-edit-content",
            Self::Protect => "pdf-protect-tab",
            Self::Changes => "compare-changes",
        })
    }

    fn glyph(self) -> &'static str {
        match self {
            Self::Explorer => regular::FOLDER,
            Self::Search => regular::SEARCH,
            Self::Tools => regular::TOOLS,
            Self::Agent => regular::CHAT_SPARKLE,
            Self::Thumbnails => regular::THUMBNAILS,
            Self::Bookmarks => regular::TEXT_BULLET_LIST_TREE,
            Self::Comments => regular::COMMENT,
            Self::Forms => regular::TEXT_BULLET_LIST_CHECKMARK,
            Self::Sign => regular::DOCUMENT_EDIT,
            Self::Signatures => regular::CHECKMARK_CIRCLE,
            Self::Edit => regular::DOCUMENT_TEXT,
            Self::Protect => regular::DOCUMENT_SETTINGS,
            Self::Changes => regular::DOCUMENT_MULTIPLE,
        }
    }
}

impl Arranged for Workspace {
    type Panel = Panel;

    fn arrangement(settings: &Settings) -> &Arrangement<Panel> {
        &settings.panels
    }

    fn arrangement_mut(settings: &mut Settings) -> &mut Arrangement<Panel> {
        &mut settings.panels
    }

    fn arrange(
        &mut self,
        change: impl FnOnce(&mut Arrangement<Panel>),
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.change_settings(|settings| change(&mut settings.panels), window, cx);
        self.leave_hidden_tools(cx);
        cx.notify();
    }
}

impl Workspace {
    fn panel_is_for_front(&self, panel: Panel) -> bool {
        let document = self.active.and_then(|id| self.session.get(id));
        match panel {
            Panel::Explorer | Panel::Search | Panel::Tools | Panel::Agent => true,
            Panel::Changes => self.compare.active.is_some(),
            Panel::Signatures => document.is_some_and(|doc| doc.is_signed()),
            _ => document.is_some(),
        }
    }

    /// The panel a side has for what is in front: the one the user chose, or
    /// another while that one has nothing to do with it.
    pub(super) fn offered(&self, side: SidebarSide, cx: &App) -> Option<Panel> {
        let panels = &cx.global::<Settings>().panels;
        let others = panels.panels(side).iter().copied();
        panels
            .shown(side)
            .into_iter()
            .chain(others)
            .find(|&panel| self.panel_is_for_front(panel))
    }

    fn open_columns(&self, cx: &App) -> Columns {
        let panels = &cx.global::<Settings>().panels;
        let open = |side| panels.open(side) && self.offered(side, cx).is_some();
        Columns {
            left: open(SidebarSide::Left),
            right: open(SidebarSide::Right),
            ..panels.columns()
        }
    }

    /// The columns in sight.
    pub(super) fn columns(&self, cx: &App) -> Columns {
        let columns = self.open_columns(cx);
        match self.window_state.crowded {
            true => columns.narrowed(self.window_state.apart_last),
            false => columns,
        }
    }

    pub(super) fn fit_columns(&mut self, window: &Window, cx: &App) {
        let viewport = window.viewport_size().width.into();
        self.window_state.crowded = !self.open_columns(cx).fit(viewport);
    }

    fn panel_on(&self, side: SidebarSide, cx: &App) -> Option<Panel> {
        let columns = self.columns(cx);
        let open = match side {
            SidebarSide::Left => columns.left,
            SidebarSide::Right => columns.right,
        };
        self.offered(side, cx).filter(|_| open)
    }

    pub(super) fn panel_visible(&self, panel: Panel, cx: &App) -> bool {
        let panels = &cx.global::<Settings>().panels;
        let side = panels.side(panel);
        match panels.is_apart(panel) {
            true => self.columns(cx).apart,
            false => self.panel_on(side, cx) == Some(panel),
        }
    }

    pub(super) fn show_panel(&mut self, panel: Panel, window: &Window, cx: &mut Context<Self>) {
        self.window_state.apart_last = cx.global::<Settings>().panels.is_apart(panel);
        if !self.panel_visible(panel, cx) {
            self.arrange(|panels| panels.show(panel), window, cx);
        }
    }

    /// Shows a panel and gives it the keyboard. One that works on the page
    /// leaves it with the page.
    pub(super) fn open_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        if panel != Panel::Search {
            self.show_panel(panel, window, cx);
        }
        match panel {
            Panel::Explorer => self.focus_explorer(window, cx),
            Panel::Search => self.open_search(None, window, cx),
            Panel::Agent => self.focus_agent(window, cx),
            Panel::Sign => self.focus_signature_name(window, cx),
            Panel::Thumbnails | Panel::Bookmarks => {
                self.navigation.reveal_current();
                self.focus.focus(window, cx);
            }
            _ => self.focus.focus(window, cx),
        }
    }

    pub(super) fn click_panel(
        &mut self,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.panel_visible(panel, cx) {
            self.open_panel(panel, window, cx);
            return;
        }
        self.arrange(|panels| panels.hide(panel), window, cx);
        self.focus.focus(window, cx);
    }

    /// What shows on the side of a panel.
    pub(super) fn panel_beside(&self, panel: Panel, cx: &App) -> Option<Panel> {
        self.panel_on(cx.global::<Settings>().panels.side(panel), cx)
    }

    /// Goes back to the page, and shows the panel that was `over` this one.
    pub(super) fn close_panel(
        &mut self,
        panel: Panel,
        over: Option<Panel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        let panels = &cx.global::<Settings>().panels;
        let side = panels.side(panel);
        match over.filter(|over| panels.side(*over) == side) {
            Some(over) => self.show_panel(over, window, cx),
            None => self.arrange(|panels| panels.hide(panel), window, cx),
        }
    }

    fn can_toggle(&self, side: SidebarSide, cx: &App) -> bool {
        self.columns(cx).at(side) || self.offered(side, cx).is_some()
    }

    pub(super) fn toggle_sidebar(
        &mut self,
        side: SidebarSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_toggle(side, cx) {
            return;
        }
        self.arrange(|panels| panels.toggle(side), window, cx);
        if !self.columns(cx).at(side) {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Puts down a tool whose panel is no longer in sight.
    fn leave_hidden_tools(&mut self, cx: &App) {
        let visible = |panel| self.panel_visible(panel, cx);
        let protect = visible(Panel::Protect);
        let usable = match self.tool {
            Tool::Select | Tool::Hand => true,
            Tool::Comment(_) => visible(Panel::Comments),
            Tool::EditText | Tool::AddText | Tool::EditImage | Tool::ResizeImage => {
                visible(Panel::Edit)
            }
            Tool::FillForm => visible(Panel::Forms),
            Tool::Signature(_) => visible(Panel::Sign),
            Tool::Redact => visible(Panel::Edit) || protect,
        };
        if !protect {
            self.legal.cancel();
        }
        if !usable {
            self.set_tool(Tool::Select);
        }
    }

    pub(super) fn side_toggle(&self, side: SidebarSide, p: Palette, cx: &App) -> Button {
        let (label, glyph, action): (_, _, Box<dyn Action>) = match side {
            SidebarSide::Left => (
                key("toggle-left-sidebar"),
                regular::PANEL_LEFT,
                Box::new(ToggleLeftSidebar),
            ),
            SidebarSide::Right => (
                key("toggle-sidebar"),
                regular::PANEL_RIGHT,
                Box::new(ToggleSidebar),
            ),
        };
        shell::panels::side_toggle(
            self.columns(cx).at(side),
            self.can_toggle(side, cx),
            command_control(label, action, p, cx),
            glyph,
            p,
            cx,
        )
    }

    pub(super) fn panel_button(&self, panel: Panel, p: Palette, cx: &Context<Self>) -> Button {
        let active = self.panel_visible(panel, cx);
        rail_button(
            self.panel_control(panel, panel.name(), p, cx),
            panel.glyph(),
            active,
            p,
        )
    }

    pub(super) fn panel_control(
        &self,
        panel: Panel,
        id: &'static str,
        p: Palette,
        cx: &Context<Self>,
    ) -> Button {
        let action: Option<Box<dyn Action>> = match panel {
            Panel::Explorer => Some(Box::new(ShowExplorer)),
            Panel::Search => Some(Box::new(FindText)),
            Panel::Agent => Some(Box::new(ribbon::Agent)),
            Panel::Comments => Some(Box::new(ribbon::Comments)),
            _ => None,
        };
        let control = button(id, p, cx).accessibility_label(panel.label());
        let control = match action {
            Some(action) => control.tooltip_with_action(panel.label(), &*action, None),
            None => control.tooltip(panel.label()),
        };
        let is_working =
            panel == Panel::Agent && !self.panel_visible(panel, cx) && self.chats().is_working(cx);
        control
            .on_click(cx.listener(move |workspace, _, window, cx| {
                workspace.click_panel(panel, window, cx);
            }))
            .when(is_working, |button| button.relative().child(working_dot(p)))
    }

    pub(super) fn panel_icons(
        &self,
        side: SidebarSide,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let settings = (side == SidebarSide::Left).then(|| {
            rail_button(
                command_control(key("settings"), Box::new(ShowSettings), p, cx),
                regular::SETTINGS,
                false,
                p,
            )
        });
        panel_rail(
            side,
            |panel: Panel| {
                self.panel_is_for_front(panel)
                    .then(|| self.panel_button(panel, p, cx))
            },
            settings,
            p,
            cx,
        )
        .into_any_element()
    }

    pub(super) fn closed_sides(&self, p: Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let columns = self.columns(cx);
        [SidebarSide::Left, SidebarSide::Right]
            .into_iter()
            .filter(|&side| !columns.at(side))
            .map(|side| closed_side(side, p, cx))
            .collect()
    }

    /// The panel that an open column shows.
    pub(super) fn sidebar(
        &self,
        column: Column,
        thumbnails: &mut Thumbnails,
        agent: &mut Option<AnyElement>,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let panel = match column {
            Column::Side(side) => self.panel_on(side, cx)?,
            Column::Apart if self.columns(cx).apart => Panel::Agent,
            Column::Apart => return None,
        };
        let width = self.sidebar_widths(window, cx).of(column);
        let document = self.active.and_then(|id| self.session.get(id));
        let actions = match panel {
            Panel::Explorer => Some(self.explorer_actions(p, cx)),
            Panel::Comments => Some(self.comment_filter(p, cx)),
            Panel::Agent => Some(self.agent_actions(p, cx).into_any_element()),
            _ => None,
        };
        let mut status = None;
        let body = match (panel, document) {
            (Panel::Explorer, _) => {
                let (body, count) = self.explorer_panel(p, window, cx);
                status = Some(shell::panels::count_shown("explorer-count", count));
                body
            }
            (Panel::Search, _) => {
                let count = self.search_count();
                status = count.map(|count| shell::panels::count_shown("search-count", count));
                self.search_panel(p, cx)
            }
            (Panel::Tools, _) => self.tools_panel(p, cx),
            (Panel::Agent, _) => agent.take().expect("the panel in sight was drawn"),
            (Panel::Changes, _) => self.compare.changes_panel(p, cx),
            (Panel::Thumbnails, Some(doc)) => {
                self.thumbnails(doc, std::mem::take(thumbnails), p, cx)
            }
            (Panel::Bookmarks, Some(doc)) => self.bookmark_tree(doc.id, p, cx),
            (Panel::Comments, Some(doc)) => self.comments_panel(doc, width, p, cx),
            (Panel::Forms, Some(doc)) => self.forms_panel(doc, p, cx),
            (Panel::Sign, Some(doc)) => self.signing_panel(doc, p, cx),
            (Panel::Signatures, Some(doc)) => self.signatures_panel(doc, p, cx),
            (Panel::Edit, Some(doc)) => self.content_panel(doc, p, cx),
            (Panel::Protect, Some(doc)) => self.legal_panel(doc, p, cx),
            (_, None) => unreachable!("a panel of a PDF without one"),
        };
        let sidebar = Sidebar {
            column,
            width,
            label: panel.label(),
            header: panel_header(column, panel.label(), p, cx)
                .justify_between()
                .children(actions)
                .into_any_element(),
            body,
            status,
            focus: (panel == Panel::Agent).then_some(&self.agent_focus),
            resizable: true,
        }
        .render(p, window, cx);
        Some(panel_landing(sidebar, column.side(), p, cx).into_any_element())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gpui_kit::test::TestWindowExt as _;

    use super::*;

    /// Opens a panel with its icon, on a side that is open.
    pub(in crate::workspace) fn open_panel(panel: Panel, window: &mut Window, cx: &mut App) {
        let panels = &mut cx.global_mut::<Settings>().panels;
        let side = panels.side(panel);
        if !panels.open(side) {
            panels.toggle(side);
        }
        window.render_frame(cx);
        let sidebar = match side {
            SidebarSide::Left => "left-sidebar",
            SidebarSide::Right => "right-sidebar",
        };
        if window.find(sidebar).label() != Some(&*panel.label()) {
            window.click(panel.name(), cx);
            window.render_frame(cx);
        }
    }
}
