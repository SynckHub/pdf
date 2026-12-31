use gpui_kit::{
    Action, AnyElement, App, CursorStyle, actions, component::Selectable as _, div, prelude::*,
};
use pdfcraft_engine::{Markup, StampKind};
use shell::{
    l10n::key,
    metrics,
    palette::Palette,
    widgets::{ButtonLabel as _, button},
};

use crate::l10n::tr;

actions!(pdf, [SelectTool, HandTool]);

/// Exactly one tool owns a gesture on the page surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tool {
    #[default]
    Select,
    Hand,
    Comment(CommentTool),
    EditText,
    AddText,
    EditImage,
    ResizeImage,
    FillForm,
    Signature(SignatureTool),
    Redact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignatureTool {
    Typed,
    Initials,
    Draw,
    Image,
    Date,
    Certificate,
}

impl SignatureTool {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Typed => key("pdf-place-signature"),
            Self::Initials => key("pdf-initials-tool"),
            Self::Draw => key("pdf-draw-signature"),
            Self::Image => key("pdf-place-signature-image"),
            Self::Certificate => key("pdf-sign-with-certificate"),
            Self::Date => key("pdf-sign-date"),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommentTool {
    Note,
    Rectangle,
    Oval,
    Arrow,
    Ink,
    TextBox,
    Stamp(StampKind),
    Markup(Markup),
}

impl CommentTool {
    pub(crate) const SHAPES: [Self; 4] = [Self::Rectangle, Self::Oval, Self::Arrow, Self::Ink];
    pub(crate) const STAMPS: [Self; 3] = [
        Self::Stamp(StampKind::Approved),
        Self::Stamp(StampKind::Draft),
        Self::Stamp(StampKind::Confidential),
    ];

    pub(crate) fn icon(self, p: Palette) -> shell::widgets::CommandIcon {
        use shell::{icons::regular::*, palette::CommandFamily::*};
        let (glyph, family) = match self {
            Self::Note => (COMMENT, Green),
            Self::Rectangle => (SQUARE, Green),
            Self::Oval => (OVAL, Green),
            Self::Arrow => (ARROW_UP_RIGHT, Green),
            Self::Ink => (INK_STROKE, Green),
            Self::TextBox => (TEXTBOX, Blue),
            Self::Stamp(StampKind::Approved) => (CHECKMARK_CIRCLE, Green),
            Self::Stamp(StampKind::Draft) => (DOCUMENT_EDIT, Blue),
            Self::Stamp(StampKind::Confidential) => (LOCK_CLOSED, Red),
            Self::Stamp(_) => (STAMP, Neutral),
            Self::Markup(Markup::Highlight) => (HIGHLIGHT, Orange),
            Self::Markup(Markup::Underline) => (TEXT_UNDERLINE, Blue),
            Self::Markup(Markup::StrikeOut) => (TEXT_STRIKETHROUGH, Red),
            Self::Markup(Markup::Squiggly) => (TEXT_UNDERLINE, Green),
        };
        shell::widgets::CommandIcon::new(glyph, family, p)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Note => key("add-pdf-note"),
            Self::Rectangle => key("draw-rectangle"),
            Self::Oval => key("draw-oval"),
            Self::Arrow => key("draw-arrow"),
            Self::Ink => key("draw-ink"),
            Self::TextBox => key("add-text-box"),
            Self::Stamp(StampKind::Approved) => key("stamp-approved"),
            Self::Stamp(StampKind::Draft) => key("stamp-draft"),
            Self::Stamp(StampKind::Confidential) => key("stamp-confidential"),
            Self::Stamp(_) => key("stamp-tool"),
            Self::Markup(kind) => markup_label(kind),
        }
    }
}

pub(crate) fn markup_label(kind: Markup) -> &'static str {
    match kind {
        Markup::Highlight => key("highlight-text"),
        Markup::Underline => key("comment-underline-text"),
        Markup::StrikeOut => key("comment-strike-text"),
        Markup::Squiggly => key("pdf-change"),
    }
}

impl Tool {
    pub(crate) fn selects_text(self) -> bool {
        matches!(self, Self::Select | Self::Comment(CommentTool::Markup(_)))
    }

    pub(crate) fn cursor(self) -> CursorStyle {
        match self {
            Self::Select => CursorStyle::Arrow,
            Self::Hand => CursorStyle::OpenHand,
            Self::EditText | Self::Comment(CommentTool::Markup(_)) => CursorStyle::IBeam,
            Self::FillForm => CursorStyle::PointingHand,
            _ => CursorStyle::Crosshair,
        }
    }

    pub(crate) fn controls(self, locked: bool, p: Palette, cx: &App) -> AnyElement {
        let control = |tool, key, action: Box<dyn Action>| {
            button(key, p, cx)
                .h(metrics::control_mini())
                .label_text(tr(key), cx)
                .tooltip(tr(key))
                .selected(self == tool)
                .toggled(self == tool)
                .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        };
        div()
            .flex()
            .items_center()
            .gap(metrics::S4)
            .child(control(
                Self::Select,
                key("select-tool"),
                Box::new(SelectTool),
            ))
            .child(control(Self::Hand, key("hand-tool"), Box::new(HandTool)))
            .children(match self {
                Self::Comment(tool) => Some(tr(tool.label())),
                Self::EditText => Some(tr("pdf-select-text")),
                Self::AddText => Some(tr("pdf-add-text")),
                Self::EditImage => Some(tr("edit-image-tool")),
                Self::ResizeImage => Some(tr("resize-image-tool")),
                Self::FillForm => Some(tr("choose-fill-form")),
                Self::Signature(tool) => Some(tr(tool.label())),
                Self::Redact => Some(tr("pdf-mark-redaction")),
                Self::Select | Self::Hand => None,
            })
            .when(locked, |row| {
                row.child(shell::interaction::lock_indicator())
            })
            .into_any_element()
    }
}
