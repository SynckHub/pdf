use std::{collections::HashMap, fs};

use gpui_kit::{
    base::{Disableable as _, Selectable as _},
    component::{button::Button, input::InputState},
    prelude::*,
    *,
};
use pdfcraft_engine::{DocId, Document, Edit, NewAnnotation, SignatureImage, Style, sign};
use shell::{
    icons::regular,
    metrics,
    palette::Palette,
    panels::tools,
    scrollbar::PanelList,
    settings::Interface,
    widgets::{ButtonLabel as _, button, icon, input, primary_button},
};

use zeroize::Zeroizing;

use super::{Panel, Workspace};
use crate::{
    l10n::{tr, tr_args},
    tool::SignatureTool,
};

#[cfg(all(target_os = "macos", feature = "layout-capture"))]
mod capture;

mod certify;
mod fill;
mod pad;
mod panel;
mod platform;
mod validation;

#[cfg(test)]
mod tests;

/// Where a signature with a certificate goes.
#[derive(Clone, Default, PartialEq, Eq)]
enum Place {
    #[default]
    Box,
    Field(DocId, String),
    Invisible,
}

#[derive(Default)]
pub(super) struct PdfSigning {
    typed: Option<Entity<InputState>>,
    pad: pad::Pad,
    image: Option<SignatureImage>,
    identities: Vec<Option<sign::DigitalId>>,
    owner_passwords: HashMap<DocId, Zeroizing<String>>,
    selected: Option<usize>,
    loading: bool,
    listing: bool,
    place: Place,
    timestamp: Option<Entity<InputState>>,
    signing: bool,
    validated: Option<panel::Validation>,
    validation_scroll: ScrollHandle,
    scroll: ScrollHandle,
}

impl PdfSigning {
    pub(super) fn remember_owner_password(&mut self, doc: DocId, password: Zeroizing<String>) {
        self.owner_passwords.insert(doc, password);
    }

    pub(super) fn forget_owner_password(&mut self, doc: DocId) {
        self.owner_passwords.remove(&doc);
    }

    pub(super) fn input_focused(&self, window: &Window, cx: &App) -> bool {
        [self.typed.as_ref(), self.timestamp.as_ref()]
            .into_iter()
            .flatten()
            .any(|entry| entry.read(cx).focus_handle(cx).contains_focused(window, cx))
    }
}

impl Workspace {
    /// The fields of the panel, which stay what they are once they exist.
    pub(super) fn prepare_signing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.signing.typed.is_none() {
            let name = cx.global::<Interface>().comment_author();
            self.signing.typed = Some(cx.new(|cx| InputState::new(window, cx).default_value(name)));
        }
        if self.signing.timestamp.is_none() {
            let server = cx.global::<crate::settings::Settings>();
            let server = server.timestamp_server.clone().unwrap_or_default();
            self.signing.timestamp =
                Some(cx.new(|cx| InputState::new(window, cx).default_value(server)));
        }
    }

    pub(super) fn focus_signature_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_signing(window, cx);
        if let Some(input) = &self.signing.typed {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub(super) fn signing_panel(
        &self,
        doc: &Document,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let list = tools::panel()
            .id("pdf-signing-controls")
            .child(self.fill_sign_controls(doc, p, cx))
            .child(self.certificate_controls(doc, p, cx));
        PanelList::new("pdf-signing-scroll", list)
            .tracked(&self.signing.scroll)
            .into_any_element()
    }
}

/// One way to sign: a row with its icon, outlined so that it reads as a button.
fn way_to_sign(
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: SharedString,
    p: Palette,
    cx: &App,
) -> Button {
    button(id, p, cx)
        .w_full()
        .accessibility_label(label.clone())
        .border(metrics::SEPARATOR)
        .border_color(p.border)
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .gap(metrics::S8)
                .child(icon(glyph, metrics::ICON, p.ink))
                .child(div().min_w(Pixels::ZERO).truncate().child(label)),
        )
}

/// What to do on the page now.
fn hint(label: &'static str, p: Palette, cx: &App) -> Div {
    div()
        .text_size(metrics::text_small(cx))
        .text_color(p.ink)
        .child(tr(label))
}

fn sign_name_invalid(name: &str) -> bool {
    name.chars()
        .take(pdfcraft_engine::MAX_SIGNATURE_CHARS + 1)
        .count()
        > pdfcraft_engine::MAX_SIGNATURE_CHARS
        || pdfcraft_engine::script_missing(name).is_some()
}
