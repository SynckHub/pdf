use pdfcraft_engine::TabOrder;
use shell::l10n::key;
use shell::statistics::Commands as _;

use super::*;
use crate::{reader::PageSelection, tool::Tool};

actions!(pdf, [NextFormField, PreviousFormField]);

fn tab_field_rank(field: &FormField) -> usize {
    field
        .widgets
        .iter()
        .filter(|widget| !widget.hidden)
        .map(|widget| widget.tab)
        .min()
        .unwrap_or(usize::MAX)
}

pub(super) fn ordered_fields(doc: &Document) -> Vec<(usize, &FormField)> {
    let mut fields: Vec<_> = doc
        .form
        .iter()
        .enumerate()
        .filter(|(_, field)| fillable_field(field))
        .collect();
    fields.sort_by_key(|(_, field)| tab_field_rank(field));
    fields
}

impl Workspace {
    pub(crate) fn bind_form_keys(cx: &mut App) {
        cx.bind_keys([
            KeyBinding::new("tab", NextFormField, Some("PdfReader")),
            KeyBinding::new("shift-tab", PreviousFormField, Some("PdfReader")),
        ]);
    }

    pub(in crate::workspace) fn forms_bindings(root: Div, cx: &Context<Self>) -> Div {
        root.on_command(cx.listener(|workspace, _: &NextFormField, window, cx| {
            workspace.form_tab(false, window, cx)
        }))
        .on_command(cx.listener(|workspace, _: &PreviousFormField, window, cx| {
            workspace.form_tab(true, window, cx)
        }))
    }

    fn form_tab(&mut self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel_visible(Panel::Forms, cx)
            && (self.tool == Tool::FillForm
                || self
                    .forms
                    .selected
                    .as_ref()
                    .is_some_and(|field| Some(field.target.doc) == self.active))
            && self.window_state.settings.is_none()
            && !self.picker_open()
            && (self.focus.is_focused(window) || self.forms.input_focused(window, cx))
            && self.step_form_field(backward, window, cx)
        {
            return;
        }
        cx.propagate();
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(in crate::workspace) fn stage_form_capture(
        &mut self,
        scene: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if scene != "forms" {
            return false;
        }
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return false;
        };
        let Some(info) = doc.info.pages.first() else {
            return false;
        };
        let rect = info
            .view_rect_to_user([64., 130., 214., 160.])
            .map(f64::from);
        let id = doc.id;
        self.panel_pending = Some(Panel::Forms);
        self.tool = Tool::FillForm;
        self.apply_edit(
            id,
            Edit::AddField {
                page: 0,
                rect,
                kind: pdfcraft_engine::NewField::Text { multiline: false },
                name: Some(tr("capture-form-name").to_string()),
            },
            0,
            cx,
        )
    }

    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    pub(in crate::workspace) fn type_capture_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(FormText::Single(input)) = self
            .forms
            .selected
            .as_ref()
            .and_then(|edit| edit.input.as_ref())
        else {
            return false;
        };
        input.update(cx, |input, cx| {
            input.set_value(tr("capture-signer"), window, cx)
        });
        true
    }

    pub(super) fn form_tools(&self, doc: &Document, p: Palette, cx: &Context<Self>) -> Div {
        use gpui_kit::component::Selectable as _;
        let edit = doc.allows_modification();
        let fill = doc.allows_form_filling() && doc.form.iter().any(fillable_field);
        let page = self.current_page().unwrap_or(0);
        let order = doc.tab_orders().get(page).copied();
        let selected = self
            .forms
            .selected
            .as_ref()
            .is_some_and(|field| field.target.doc == doc.id);
        div()
            .flex()
            .flex_col()
            .gap(metrics::S12)
            .when(fill, |body| {
                body.child(
                    panel_tools::section(tr("pdf-tools-forms"), p, cx)
                        .child(
                            panel_tools::action("choose-fill-form", tr("choose-fill-form"), p, cx)
                                .tooltip(tr("choose-fill-form"))
                                .selected(self.tool == Tool::FillForm)
                                .on_click(cx.listener(|workspace, event, window, cx| {
                                    workspace.arm_tool(
                                        Tool::FillForm,
                                        shell::interaction::locks_tool(event),
                                        window,
                                        cx,
                                    )
                                })),
                        )
                        .child(
                            panel_tools::action("clear-pdf-form", tr("clear-pdf-form"), p, cx)
                                .on_click(
                                    cx.listener(|workspace, _, _, cx| workspace.clear_pdf_form(cx)),
                                ),
                        ),
                )
            })
            .when(
                edit && order.is_some()
                    && doc.form.iter().any(|field| {
                        field
                            .widgets
                            .iter()
                            .any(|widget| !widget.hidden && widget.page == Some(page))
                    }),
                |body| {
                    body.child(
                        panel_tools::section(tr("pdf-tab-order"), p, cx)
                            .child(panel_tools::segments(
                                p,
                                [
                                    (TabOrder::Row, key("pdf-tab-by-row")),
                                    (TabOrder::Column, key("pdf-tab-by-column")),
                                    (TabOrder::Structure, key("pdf-tab-by-structure")),
                                    (TabOrder::Annotations, key("pdf-tab-manual")),
                                ]
                                .map(|(value, label)| {
                                    let active = order == Some(value);
                                    button(label, p, cx)
                                        .label_text(tr(label), cx)
                                        .tooltip(tr(label))
                                        .selected(active)
                                        .toggled(active)
                                        .on_click(cx.listener(move |workspace, _, _, cx| {
                                            workspace.set_form_order(value, cx)
                                        }))
                                }),
                            ))
                            .when(selected, |body| {
                                body.child(panel_tools::segments(
                                    p,
                                    [
                                        (true, key("pdf-tab-earlier")),
                                        (false, key("pdf-tab-later")),
                                    ]
                                    .map(|(earlier, label)| {
                                        button(label, p, cx).label_text(tr(label), cx).on_click(
                                            cx.listener(move |workspace, _, _, cx| {
                                                workspace.move_form_field(earlier, cx)
                                            }),
                                        )
                                    }),
                                ))
                            }),
                    )
                },
            )
    }

    fn set_form_order(&mut self, order: TabOrder, cx: &mut Context<Self>) {
        let (Some(id), Some(page)) = (self.active, self.current_page()) else {
            return;
        };
        self.apply_edit(
            id,
            Edit::SetTabOrder {
                pages: vec![page],
                order,
            },
            page,
            cx,
        );
    }

    fn move_form_field(&mut self, earlier: bool, cx: &mut Context<Self>) {
        let (Some(id), Some(page)) = (self.active, self.current_page()) else {
            return;
        };
        let Some(selected) = self
            .forms
            .selected
            .as_ref()
            .filter(|field| field.target.doc == id)
        else {
            return;
        };
        let name = selected.target.name.clone();
        self.apply_edit(id, Edit::MoveInTabOrder { name, earlier }, page, cx);
    }

    fn clear_pdf_form(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        if self.apply_edit(
            id,
            Edit::ResetForm { names: None },
            self.current_page().unwrap_or(0),
            cx,
        ) {
            self.forms.selected = None;
        }
    }

    pub(in crate::workspace) fn fill_form_gesture(
        &mut self,
        id: DocId,
        region: PageSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc) = self.session.get(id).filter(|doc| doc.allows_form_filling()) else {
            return false;
        };
        let Some(info) = doc.info.pages.get(region.page) else {
            return false;
        };
        let [x, y] = info.view_to_user_f64(
            f64::from(region.end[0] * info.width),
            f64::from(region.end[1] * info.height),
        );
        let hit = doc
            .form
            .iter()
            .filter(|field| fillable_field(field) && !field.read_only())
            .find_map(|field| {
                field
                    .widgets
                    .iter()
                    .enumerate()
                    .find_map(|(index, widget)| {
                        let [left, bottom, right, top] = widget.rect;
                        (widget.page == Some(region.page)
                            && !widget.hidden
                            && !widget.read_only
                            && (left..=right).contains(&x)
                            && (bottom..=top).contains(&y))
                        .then_some((field, index))
                    })
            });
        let Some((field, widget)) = hit else {
            return false;
        };
        let target = FormTarget {
            doc: id,
            generation: doc.edit_generation(),
            name: field.name.clone(),
        };
        let value = match field.kind {
            FormFieldKind::CheckBox | FormFieldKind::Radio => button_value(field, widget),
            _ => None,
        };
        self.choose_form_field(id, &target.name, false, window, cx);
        if let Some(value) = value {
            self.set_form_value(&target, value, cx);
        }
        true
    }

    pub(in crate::workspace) fn form_key(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.panel_visible(Panel::Forms, cx) || !self.focus.is_focused(window) {
            return false;
        }
        let Some(target) = self.forms.selected.as_ref().map(|edit| &edit.target) else {
            return false;
        };
        let Some(doc) = self
            .session
            .get(target.doc)
            .filter(|doc| self.active == Some(doc.id) && doc.allows_form_filling())
        else {
            return false;
        };
        let Some(field) = doc
            .form
            .iter()
            .find(|field| field.name == target.name && !field.read_only())
        else {
            return false;
        };
        let key = event.keystroke.key.as_str();
        let backwards = matches!(key, "left" | "up");
        let arrows = backwards || matches!(key, "right" | "down");
        let value = match field.kind {
            FormFieldKind::CheckBox | FormFieldKind::Radio
                if key == "space" || (field.kind == FormFieldKind::Radio && arrows) =>
            {
                let widgets: Vec<_> = (0..field.widgets.len())
                    .filter(|&index| {
                        let widget = &field.widgets[index];
                        !widget.hidden && !widget.read_only && field.export_of(index).is_some()
                    })
                    .collect();
                if widgets.is_empty() {
                    return false;
                }
                let selected = widgets.iter().position(|&i| is_checked(field, i));
                let index = if arrows {
                    next_index(selected, widgets.len(), backwards)
                } else {
                    selected.unwrap_or(0)
                };
                if field.kind == FormFieldKind::Radio && selected == Some(index) {
                    None
                } else {
                    button_value(field, widgets[index])
                }
            }
            FormFieldKind::Combo if arrows && !field.options.is_empty() => {
                let selected = field.selected.first().copied();
                let index = next_index(selected, field.options.len(), backwards);
                (selected != Some(index)).then(|| FieldValue::ChoiceIndices(vec![index]))
            }
            _ => return false,
        };
        if let Some(value) = value
            && !(key == "space" && event.is_held)
        {
            let target = FormTarget {
                generation: doc.edit_generation(),
                ..target.clone()
            };
            self.set_form_value(&target, value, cx);
        }
        true
    }

    pub(in crate::workspace) fn step_form_field(
        &mut self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc) = self
            .active
            .and_then(|id| self.session.get(id))
            .filter(|doc| doc.allows_form_filling())
        else {
            return false;
        };
        let id = doc.id;
        let ordered: Vec<_> = ordered_fields(doc)
            .into_iter()
            .map(|(_, field)| field)
            .filter(|field| !field.read_only())
            .collect();
        if ordered.is_empty() {
            return false;
        }
        let current = self
            .forms
            .selected
            .as_ref()
            .filter(|field| field.target.doc == id);
        let offset = current.and_then(|current| {
            ordered
                .iter()
                .position(|field| field.name == current.target.name)
        });
        let next = next_index(offset, ordered.len(), backward);
        let name = ordered[next].name.clone();
        if let Some((current, field)) = current.zip(offset.map(|index| ordered[index]))
            && let Some(input) = &current.input
        {
            let text = input.value(cx);
            if field.value.first().map_or("", String::as_str) != text {
                let target = current.target.clone();
                let generation = doc.edit_generation();
                let value = if field.kind == FormFieldKind::Combo {
                    FieldValue::Choice(vec![text])
                } else {
                    FieldValue::Text(text)
                };
                self.set_form_value(&target, value, cx);
                if self
                    .session
                    .get(id)
                    .is_some_and(|doc| doc.edit_generation() == generation)
                {
                    return true;
                }
            }
        }
        self.choose_form_field(id, &name, true, window, cx);
        true
    }
}

fn next_index(selected: Option<usize>, len: usize, backwards: bool) -> usize {
    match (selected, backwards) {
        (Some(index), true) => (index + len - 1) % len,
        (Some(index), false) => (index + 1) % len,
        (None, false) => 0,
        (None, true) => len - 1,
    }
}

fn is_checked(field: &FormField, index: usize) -> bool {
    let widget = &field.widgets[index];
    widget.on_state.is_some() && widget.state == widget.on_state
}

fn button_value(field: &FormField, index: usize) -> Option<FieldValue> {
    if !is_checked(field, index) {
        return field.export_of(index).map(|_| FieldValue::Widget(index));
    }
    if field.has(field_flags::REQUIRED | field_flags::NO_TOGGLE_TO_OFF) {
        return None;
    }
    Some(if field.kind == FormFieldKind::CheckBox {
        FieldValue::Check(false)
    } else {
        FieldValue::Radio(None)
    })
}
