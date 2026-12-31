use std::collections::HashSet;

use gpui_kit::component::input::{InputEvent, InputState};
use shell::{
    explorer::files,
    picker::{self, Kind, OverlayFrame, PickerRow, PickerView, fuzzy_score},
    workspace::path_name,
};

use super::{ribbon::Ribbon, window::PdfFiles, *};

actions!(pdf, [CommandPalette, QuickOpen]);

pub(super) struct Picker {
    kind: Kind,
    input: Entity<InputState>,
    paths: Vec<PathBuf>,
    loading: bool,
    selected: usize,
    scroll: ScrollHandle,
    _input: Subscription,
}

pub(super) struct PickerState {
    picker: Option<Picker>,
    focus: FocusHandle,
    return_focus: Option<WeakFocusHandle>,
}

impl PickerState {
    pub fn new(cx: &App) -> Self {
        Self {
            picker: None,
            focus: cx.focus_handle(),
            return_focus: None,
        }
    }
}

enum Item {
    Path(PathBuf),
    Action(&'static str, Box<dyn Action>),
}

impl Item {
    fn id(&self) -> ElementId {
        match self {
            Self::Path(path) => std::sync::Arc::<Path>::from(path.as_path()).into(),
            Self::Action(_, action) => action.name().into(),
        }
    }

    fn label(&self) -> SharedString {
        match self {
            Self::Path(path) => path_name(path),
            Self::Action(key, _) => tr(key),
        }
    }

    fn hint(&self, workspace: &Workspace, window: &Window, cx: &App) -> Option<SharedString> {
        match self {
            Self::Path(path) => {
                let parent = path.parent()?;
                let hint = workspace
                    .window_state
                    .tree
                    .as_ref()
                    .and_then(|tree| parent.strip_prefix(&tree.root).ok())
                    .filter(|path| !path.as_os_str().is_empty())
                    .unwrap_or(parent);
                Some(shell::workspace::path_text(hint))
            }
            Self::Action(_, action) => window
                .highest_precedence_binding_for_action_in(&**action, &workspace.focus)
                .map(|binding| {
                    binding
                        .keystrokes()
                        .iter()
                        .map(|key| key.unparse(cx.platform_info().os))
                        .collect::<Vec<_>>()
                        .join(" ")
                        .into()
                }),
        }
    }
}

impl Workspace {
    pub(super) fn picker_open(&self) -> bool {
        self.picker.picker.is_some()
    }

    fn open_picker(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.open() {
            return;
        }
        if self.picker.picker.is_none() {
            self.picker.return_focus = window.focused(cx).map(|focus| focus.downgrade());
        }
        let input = cx.new(|cx| InputState::new(window, cx));
        let input_events =
            cx.subscribe_in(
                &input,
                window,
                |workspace, _, event, window, cx| match event {
                    InputEvent::PressEnter { .. } => workspace.confirm_picker(window, cx),
                    InputEvent::Change => {
                        if let Some(picker) = &mut workspace.picker.picker {
                            picker.selected = 0;
                            picker.scroll.set_offset(Point::default());
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            );
        let paths: Vec<_> = self
            .documents
            .iter()
            .map(|doc| doc.path.clone())
            .chain(
                cx.global::<Recent<window::PdfFiles>>()
                    .documents
                    .iter()
                    .cloned(),
            )
            .collect();
        let root = self
            .window_state
            .tree
            .as_ref()
            .map(|tree| tree.root.clone());
        let loading = kind == Kind::Documents && root.is_some();
        self.picker.picker = Some(Picker {
            kind,
            input: input.clone(),
            paths: paths.clone(),
            loading,
            selected: 0,
            scroll: ScrollHandle::new(),
            _input: input_events,
        });
        if loading {
            let input_id = input.entity_id();
            cx.spawn_in(window, async move |entity, cx| {
                let indexed = cx
                    .background_executor()
                    .spawn(async move {
                        let folder = root.map(|root| files::<PdfFiles>(root, || false));
                        paths
                            .into_iter()
                            .chain(folder.into_iter().flatten())
                            .collect()
                    })
                    .await;
                let _ = entity.update(cx, |workspace, cx| {
                    if let Some(picker) = &mut workspace.picker.picker
                        && picker.input.entity_id() == input_id
                    {
                        picker.paths = indexed;
                        picker.loading = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        input.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn dismiss_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.picker = None;
        let focus = self
            .picker
            .return_focus
            .take()
            .and_then(|focus| focus.upgrade())
            .filter(|focus| self.focus.contains(focus, window))
            .unwrap_or_else(|| self.focus.clone());
        focus.focus(window, cx);
        cx.notify();
    }

    fn picker_items(&self, picker: &Picker, cx: &App) -> Vec<Item> {
        let mut seen = HashSet::new();
        let items: Vec<_> = match picker.kind {
            Kind::Commands => Ribbon::ALL
                .into_iter()
                .flat_map(|tab| self.ribbon_controls(tab).into_iter().flatten())
                .filter(|control| control.enabled)
                .map(|control| Item::Action(control.key, control.action))
                .chain(super::Kind::ALL.map(|kind| Item::Action(kind.label(), kind.action())))
                .chain([
                    Item::Action(key("new-tab"), Box::new(NewTab)),
                    Item::Action(key("open-folder"), Box::new(OpenFolder)),
                    Item::Action(key("settings"), Box::new(ShowSettings)),
                    Item::Action(key("quick-open"), Box::new(QuickOpen)),
                ])
                .filter(
                    |item| matches!(item, Item::Action(_, action) if seen.insert(action.name())),
                )
                .collect(),
            Kind::Documents => {
                let mut seen = HashSet::new();
                picker
                    .paths
                    .iter()
                    .filter(|&path| seen.insert(path))
                    .cloned()
                    .map(Item::Path)
                    .collect()
            }
        };
        let query = picker.input.read(cx).value().to_lowercase();
        let mut matches: Vec<_> = items
            .into_iter()
            .filter_map(|item| {
                let score = fuzzy_score(&query, &item.label().to_lowercase()).or_else(|| {
                    if let Item::Path(path) = &item {
                        fuzzy_score(&query, &path.to_string_lossy().to_lowercase())
                            .map(|score| score + 100)
                    } else {
                        None
                    }
                })?;
                Some((score, item))
            })
            .collect();
        matches.sort_by_key(|(score, _)| *score);
        matches
            .into_iter()
            .take(100)
            .map(|(_, item)| item)
            .collect()
    }

    fn confirm_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &self.picker.picker else {
            return;
        };
        if let Some(item) = self
            .picker_items(picker, cx)
            .into_iter()
            .nth(picker.selected)
        {
            self.choose_picker(item, window, cx);
        }
    }

    fn choose_picker(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_picker(window, cx);
        match item {
            Item::Path(path) => self.queue_open([path], cx),
            Item::Action(_, action) => window.dispatch_action(action, cx),
        }
    }

    fn move_picker(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(picker) = &self.picker.picker else {
            return;
        };
        let count = self.picker_items(picker, cx).len();
        if count > 0 {
            let picker = self.picker.picker.as_mut().unwrap();
            let step = if down { 1 } else { count - 1 };
            picker.selected = (picker.selected + step) % count;
            picker.scroll.scroll_to_item(picker.selected);
            cx.notify();
        }
    }

    pub(super) fn picker_overlay(
        &self,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let picker = self.picker.picker.as_ref()?;
        let results = self.picker_items(picker, cx);
        let empty = picker::empty_message(picker.loading, results.is_empty());
        let rows: Vec<_> = results
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let id = item.id();
                let target = id.clone();
                let input_id = picker.input.entity_id();
                let choose = cx.listener(move |workspace, _: &(), window, cx| {
                    if let Some(picker) = &workspace.picker.picker
                        && picker.input.entity_id() == input_id
                        && let Some(item) = workspace
                            .picker_items(picker, cx)
                            .into_iter()
                            .find(|item| item.id() == target)
                    {
                        workspace.choose_picker(item, window, cx);
                    }
                });
                PickerRow {
                    symbol: None,
                    id,
                    label: item.label(),
                    hint: item.hint(self, window, cx),
                    selected: index == picker.selected,
                    choose: Box::new(move |window, cx| choose(&(), window, cx)),
                }
            })
            .collect();
        let content = PickerView {
            title: picker.kind.title(),
            input: &picker.input,
            scroll: &picker.scroll,
            empty,
        }
        .render(rows, p, cx)
        .into_any_element();
        Some(
            picker::overlay(
                OverlayFrame {
                    title: picker.kind.title(),
                    anchored: true,
                    width: metrics::DIALOG_M,
                    focus: &self.picker.focus,
                    content,
                },
                p,
                cx.listener(|workspace, _, window, cx| workspace.dismiss_picker(window, cx)),
                cx.listener(|workspace, event: &KeyDownEvent, window, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => workspace.dismiss_picker(window, cx),
                        "up" | "down" => workspace.move_picker(event.keystroke.key == "down", cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                    window.prevent_default();
                }),
            )
            .into_any_element(),
        )
    }

    pub(super) fn picker_bindings(root: Div, cx: &Context<Self>) -> Div {
        root.on_command(cx.listener(|workspace, _: &CommandPalette, window, cx| {
            workspace.open_picker(Kind::Commands, window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &QuickOpen, window, cx| {
            workspace.open_picker(Kind::Documents, window, cx)
        }))
    }
}
