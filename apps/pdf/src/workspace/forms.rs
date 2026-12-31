use gpui_kit::{
    base::Selectable as _,
    component::{
        input::{InputState, Textarea, TextareaState},
        menu::PopupMenuItem,
    },
    prelude::*,
    *,
};
use pdfcraft_engine::{DocId, Document, Edit, FieldValue, FormField, FormFieldKind, field_flags};
use shell::{
    icons::regular,
    metrics,
    palette::Palette,
    panels::tools as panel_tools,
    scrollbar::PanelList,
    widgets::{ButtonLabel as _, button, input, primary_button},
};

use super::{Panel, Workspace};
use crate::l10n::tr;

mod tools;
use tools::ordered_fields;

#[derive(Default)]
pub(super) struct PdfForms {
    selected: Option<FormEdit>,
    scroll: ScrollHandle,
}

#[derive(Clone)]
struct FormTarget {
    doc: DocId,
    generation: u64,
    name: String,
}

struct FormEdit {
    target: FormTarget,
    input: Option<FormText>,
}

enum FormText {
    Single(Entity<InputState>),
    Multiline(Entity<TextareaState>),
}

impl FormText {
    fn new(field: &FormField, window: &mut Window, cx: &mut App) -> Option<Self> {
        if field.kind != FormFieldKind::Text
            && !(field.kind == FormFieldKind::Combo && field.has(field_flags::EDIT))
        {
            return None;
        }
        let value = field.value.first().map_or("", String::as_str);
        if field.has(field_flags::MULTILINE) && !field.has(field_flags::PASSWORD) {
            Some(Self::Multiline(cx.new(|cx| {
                let mut state = TextareaState::new(window, cx).auto_grow(2, 5);
                state.set_value(value, window, cx);
                state
            })))
        } else {
            Some(Self::Single(cx.new(|cx| {
                let mut state =
                    InputState::new(window, cx).masked(field.has(field_flags::PASSWORD));
                state.set_value(value, window, cx);
                state
            })))
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(window, cx);
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Self::Single(state) => state.read(cx).focus_handle(cx),
            Self::Multiline(state) => state.read(cx).focus_handle(cx),
        }
    }

    fn value(&self, cx: &App) -> String {
        match self {
            Self::Single(state) => state.read(cx).value().to_string(),
            Self::Multiline(state) => state.read(cx).value().to_string(),
        }
    }

    fn render(&self, name: &str, cx: &App) -> AnyElement {
        let label = SharedString::from(name.to_owned());
        match self {
            Self::Single(state) => input(state, cx)
                .accessibility_id("pdf-field-input")
                .aria_label(label)
                .into_any_element(),
            Self::Multiline(state) => Textarea::new(state)
                .accessibility_id("pdf-field-input")
                .aria_label(label)
                .into_any_element(),
        }
    }
}

impl PdfForms {
    pub(super) fn cancel_input(&mut self) {
        self.selected = None;
    }

    pub(super) fn input_focused(&self, window: &Window, cx: &App) -> bool {
        self.selected
            .as_ref()
            .and_then(|edit| edit.input.as_ref())
            .is_some_and(|input| input.focus_handle(cx).contains_focused(window, cx))
    }

    pub(super) fn close_document(&mut self, id: DocId) {
        if self
            .selected
            .as_ref()
            .is_some_and(|edit| edit.target.doc == id)
        {
            self.selected = None;
        }
    }
}

impl Workspace {
    pub(super) fn forms_panel(&self, doc: &Document, p: Palette, cx: &Context<Self>) -> AnyElement {
        let selected = self
            .forms
            .selected
            .as_ref()
            .filter(|edit| edit.target.doc == doc.id);
        let id = doc.id;
        let content = panel_tools::panel()
            .id("pdf-form-list")
            .child(self.form_tools(doc, p, cx))
            .child(
                panel_tools::section(tr("pdf-tools-form-fields"), p, cx)
                    .children(ordered_fields(doc).into_iter().map(|(index, field)| {
                        let name = field.name.clone();
                        let label = field_title(field);
                        let current = selected.filter(|edit| edit.target.name == name);
                        let toggle = panel_tools::action(
                            ("pdf-form-field", index),
                            label.to_owned().into(),
                            p,
                            cx,
                        )
                        .selected(current.is_some())
                        .on_click(cx.listener(
                            move |workspace, _, window, cx| {
                                workspace.choose_form_field(id, &name, true, window, cx);
                            },
                        ));
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::S4)
                            .child(toggle)
                            .when_some(current, |row, edit| {
                                row.child(self.field_editor(doc, field, edit, p, cx))
                            })
                    }))
                    .when(!doc.form.iter().any(fillable_field), |content| {
                        content.child(
                            div()
                                .p(metrics::S12)
                                .text_color(p.muted)
                                .child(tr("pdf-no-fields")),
                        )
                    }),
            );
        PanelList::new("pdf-forms-scroll", content)
            .tracked(&self.forms.scroll)
            .into_any_element()
    }

    fn choose_form_field(
        &mut self,
        id: DocId,
        name: &str,
        reveal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != Some(id) {
            return;
        }
        let Some(doc) = self.session.get(id) else {
            return;
        };
        let Some(field) = doc
            .form
            .iter()
            .find(|field| field.name == name && fillable_field(field))
        else {
            return;
        };
        let generation = doc.edit_generation();
        if self.forms.selected.as_ref().is_some_and(|edit| {
            edit.target.doc == id
                && edit.target.name == name
                && edit.target.generation == generation
        }) {
            if let Some(input) = self
                .forms
                .selected
                .as_ref()
                .and_then(|edit| edit.input.as_ref())
            {
                input.focus(window, cx);
            }
            return;
        }
        let input = (doc.allows_form_filling() && !field.read_only())
            .then(|| FormText::new(field, window, cx))
            .flatten();
        if reveal
            && let Some(widget) = field
                .widgets
                .iter()
                .filter(|widget| !widget.hidden)
                .min_by_key(|widget| widget.tab)
            && let Some(page) = widget.page
            && let Some(tab) = self.documents.get_id(id)
        {
            let [left, bottom, right, top] = widget.rect;
            let at =
                doc.info.pages[page].user_to_view_f64((left + right) / 2., (bottom + top) / 2.);
            tab.reader.reveal(page, at.map(|pixel| pixel as f32));
        }
        if let Some(input) = &input {
            input.focus(window, cx);
        } else {
            self.focus_reader(window, cx);
        }
        self.forms.selected = Some(FormEdit {
            target: FormTarget {
                doc: id,
                generation,
                name: name.to_owned(),
            },
            input,
        });
        cx.notify();
    }

    fn field_editor(
        &self,
        doc: &Document,
        field: &FormField,
        edit: &FormEdit,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let body = div()
            .flex()
            .flex_col()
            .gap(metrics::S4)
            .p(metrics::S8)
            .bg(p.paper)
            .rounded(metrics::RADIUS);
        if !doc.allows_form_filling() || field.read_only() {
            return body.child(tr("pdf-field-read-only"));
        }
        let target = &edit.target;
        let pick = |index, name: SharedString, value: FieldValue, selected| {
            let target = target.clone();
            button(("pdf-field-choice", index), p, cx)
                .selected(selected)
                .label_text(name, cx)
                .on_click(cx.listener(move |workspace, _, _, cx| {
                    workspace.set_form_value(&target, value.clone(), cx);
                }))
        };
        let optional = !field.has(field_flags::REQUIRED);
        match field.kind {
            FormFieldKind::Text => body.children(edit.input.as_ref().map(|input| {
                self.form_text_input(input, target, false, field_title(field), p, cx)
            })),
            FormFieldKind::CheckBox | FormFieldKind::Radio => {
                let checkbox = field.kind == FormFieldKind::CheckBox;
                let options: Vec<_> = (0..field.widgets.len())
                    .filter(|&index| {
                        !field.widgets[index].hidden && !field.widgets[index].read_only
                    })
                    .filter_map(|index| field.export_of(index).map(|name| (index, name)))
                    .collect();
                if options.is_empty() {
                    return body.child(tr("pdf-field-read-only"));
                }
                if checkbox && options.len() == 1 {
                    let checked = !field.value.is_empty();
                    return body.child(pick(
                        0,
                        if checked {
                            tr("pdf-uncheck-field")
                        } else {
                            tr("pdf-check-field")
                        },
                        FieldValue::Check(!checked),
                        checked,
                    ));
                }
                body.children(options.into_iter().map(|(index, name)| {
                    let widget = &field.widgets[index];
                    pick(
                        index,
                        name.to_owned().into(),
                        FieldValue::Widget(index),
                        widget.state == widget.on_state,
                    )
                }))
                .when(
                    optional && !field.has(field_flags::NO_TOGGLE_TO_OFF),
                    |body| {
                        body.child(pick(
                            usize::MAX,
                            tr("pdf-clear-field"),
                            if checkbox {
                                FieldValue::Check(false)
                            } else {
                                FieldValue::Radio(None)
                            },
                            false,
                        ))
                    },
                )
            }
            FormFieldKind::Combo => {
                let selected = field.selected.first().copied();
                let label = selected
                    .and_then(|index| field.options.get(index))
                    .map(|(_, label)| SharedString::from(label.clone()))
                    .or_else(|| {
                        field
                            .value
                            .first()
                            .map(|value| SharedString::from(value.clone()))
                    })
                    .unwrap_or_else(|| tr("pdf-choose-field-option"));
                let dropdown = button("pdf-field-dropdown", p, cx)
                    .border(metrics::SEPARATOR)
                    .border_color(p.border)
                    .label_text(label, cx)
                    .tooltip(tr("pdf-choose-field-option"))
                    .child(shell::widgets::icon(
                        regular::CHEVRON_DOWN,
                        metrics::SMALL_ICON,
                        p.muted,
                    ));
                let target = target.clone();
                let options = field.options.clone();
                let workspace = cx.weak_entity();
                body.child(shell::ribbon::dropdown(
                    dropdown,
                    "pdf-field-dropdown",
                    Anchor::TopLeft,
                    cx,
                    move |mut menu, _, _| {
                        for (index, (_, label)) in options.iter().enumerate() {
                            let workspace = workspace.clone();
                            let target = target.clone();
                            menu = menu.item(
                                PopupMenuItem::new(label.clone())
                                    .checked(selected == Some(index))
                                    .on_click(move |_, window, cx| {
                                        let _ = workspace.update(cx, |workspace, cx| {
                                            if selected != Some(index) {
                                                workspace.set_form_value(
                                                    &target,
                                                    FieldValue::ChoiceIndices(vec![index]),
                                                    cx,
                                                );
                                            }
                                            workspace.focus_reader(window, cx);
                                        });
                                    }),
                            );
                        }
                        menu
                    },
                ))
                .children(edit.input.as_ref().map(|input| {
                    self.form_text_input(input, &edit.target, true, field_title(field), p, cx)
                }))
                .when(optional && !field.value.is_empty(), |body| {
                    body.child(pick(
                        usize::MAX,
                        tr("pdf-clear-field"),
                        FieldValue::ChoiceIndices(Vec::new()),
                        false,
                    ))
                })
            }
            FormFieldKind::List => {
                let multi = field.has(field_flags::MULTI_SELECT);
                body.children(field.options.iter().enumerate().map(|(index, (_, label))| {
                    let selected = field.selected.contains(&index);
                    let value = if multi {
                        let mut values = field.selected.clone();
                        if selected {
                            values.retain(|&position| position != index);
                        } else {
                            values.push(index);
                        }
                        values
                    } else {
                        vec![index]
                    };
                    pick(
                        index,
                        label.clone().into(),
                        FieldValue::ChoiceIndices(value),
                        selected,
                    )
                }))
                .children(edit.input.as_ref().map(|input| {
                    self.form_text_input(input, target, true, field_title(field), p, cx)
                }))
                .when(optional && !field.selected.is_empty(), |body| {
                    body.child(pick(
                        usize::MAX,
                        tr("pdf-clear-field"),
                        FieldValue::ChoiceIndices(Vec::new()),
                        false,
                    ))
                })
            }
            _ => body,
        }
    }

    fn form_text_input(
        &self,
        input: &FormText,
        target: &FormTarget,
        combo: bool,
        label: &str,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let target = target.clone();
        div()
            .flex()
            .flex_col()
            .gap(metrics::S4)
            .child(input.render(label, cx))
            .child(
                primary_button("pdf-apply-field", p, cx)
                    .label_text(tr("pdf-apply-field"), cx)
                    .on_click(cx.listener(move |workspace, _, _, cx| {
                        let Some(input) = workspace
                            .forms
                            .selected
                            .as_ref()
                            .and_then(|edit| edit.input.as_ref())
                        else {
                            return;
                        };
                        let text = input.value(cx);
                        let value = if combo {
                            FieldValue::Choice(vec![text])
                        } else {
                            FieldValue::Text(text)
                        };
                        workspace.set_form_value(&target, value, cx);
                    })),
            )
    }

    fn set_form_value(&mut self, target: &FormTarget, value: FieldValue, cx: &mut Context<Self>) {
        let Some(doc) = self.session.get(target.doc) else {
            return;
        };
        if self.active != Some(target.doc) {
            return;
        }
        if doc.edit_generation() != target.generation {
            self.status = Some(tr("pdf-field-changed"));
            cx.notify();
            return;
        }
        let page = self.current_page().unwrap_or(0);
        let edit = Edit::SetFieldValue {
            name: target.name.clone(),
            value,
        };
        if self.apply_edit(target.doc, edit, page, cx)
            && let Some(current) = &mut self.forms.selected
            && let Some(doc) = self.session.get(target.doc)
        {
            current.target.generation = doc.edit_generation();
        }
    }
}

fn field_title(field: &FormField) -> &str {
    field
        .tooltip
        .as_deref()
        .filter(|label| !label.is_empty())
        .unwrap_or(&field.name)
}

fn fillable_field(field: &FormField) -> bool {
    !matches!(
        field.kind,
        FormFieldKind::PushButton | FormFieldKind::Signature
    ) && field
        .widgets
        .iter()
        .any(|widget| !widget.hidden && widget.page.is_some())
}
