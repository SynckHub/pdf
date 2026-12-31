use std::{fs, path::PathBuf};

use gpui_kit::{Context, Window, component::input::InputState, prelude::*};
use pdfcraft_engine::sign::{self, Certificate};

use super::{
    Panel, Workspace,
    panel::Validation,
    platform::{Chain, Trust},
    validation::ValidationInput,
};
use crate::{
    reader::{PageSelection, Zoom},
    tool::{SignatureTool, Tool},
};

impl Workspace {
    pub(super) fn stage_certificate_capture(
        &mut self,
        scene: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc) = self.active.and_then(|id| self.session.get(id)) else {
            return false;
        };
        match scene {
            "digital-signature" => {
                let keychain = std::env::var_os("PDF_CAPTURE_KEYCHAIN").map(PathBuf::from);
                if let Some(path) = keychain {
                    let ids = sign::keychain::identities(Some(&path))
                        .expect("temporary capture keychain");
                    assert!(!ids.is_empty(), "capture keychain has no identities");
                    self.signing.identities = ids.into_iter().map(Some).collect();
                    self.signing.selected = Some(0);
                }
                self.signing.typed = Some(cx.new(|cx| InputState::new(window, cx)));
                self.signing.timestamp = Some(cx.new(|cx| InputState::new(window, cx)));
                self.panel_pending = Some(Panel::Sign);
                self.tool = Tool::Signature(SignatureTool::Certificate);
                if let Some(tab) = self.documents.get_id(doc.id) {
                    tab.reader.select_region(PageSelection {
                        page: 0,
                        start: [0.127, 0.278],
                        end: [0.498, 0.364],
                    });
                }
            }
            "signature-verdict" => {
                let anchor = std::env::var_os("PDF_CAPTURE_CERTIFICATE").map(|path| {
                    Certificate::parse(&fs::read(path).expect("capture certificate"))
                        .expect("capture certificate")
                });
                let reports = ValidationInput::new(doc).validate(false, |cert, _, _, _| Chain {
                    trust: if anchor.as_ref().is_some_and(|anchor| anchor.raw == cert.raw) {
                        Trust::Trusted
                    } else {
                        Trust::Untrusted
                    },
                    ..Default::default()
                });
                assert!(!reports.is_empty(), "capture PDF has no signatures");
                self.signing.validated = Some(Validation {
                    key: (doc.id, doc.edit_generation()),
                    reports: Some(reports),
                    checking_revocation: false,
                    checked_revocation: false,
                    task: None,
                });
                self.panel_pending = Some(Panel::Signatures);
            }
            _ => return false,
        }
        self.zoom_pending = Some(Zoom::FitWidth);
        true
    }
}
