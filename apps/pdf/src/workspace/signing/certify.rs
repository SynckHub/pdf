use std::{
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use fluent_bundle::FluentArgs;
use pdfcraft_engine::{
    OpenContext, PreparedDocument, Session, SignOptions,
    sign::{self, DigitalId, SignError, TimestampAuthority},
};
use shell::settings_view::SettingsWorkspace as _;

use super::{
    super::dialogs::{ask_new_path, named_pdf},
    platform, *,
};
use crate::{reader::PageSelection, tool::Tool};

struct TimestampServer(reqwest::Url);

impl TimestampAuthority for TimestampServer {
    fn timestamp(&self, request: &[u8]) -> Result<Vec<u8>, SignError> {
        // Only the RFC 3161 message imprint leaves the machine. A configured
        // server cannot redirect the request to another endpoint.
        let error = |detail: &dyn std::fmt::Display| SignError::Crypto(detail.to_string());
        let mut query = sign::timestamp::parse_request(request)?;
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).map_err(|e| error(&e))?;
        query.nonce = Some(u64::from_be_bytes(nonce));
        let client = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| error(&e))?;
        let response = client
            .post(self.0.clone())
            .header("Content-Type", "application/timestamp-query")
            .header("Accept", "application/timestamp-reply")
            .body(query.encode()?)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|e| error(&e.without_url()))?;
        if !response.status().is_success() {
            return Err(error(&response.status()));
        }
        const MAX_RESPONSE: u64 = 4 * 1024 * 1024;
        let mut bytes = Vec::new();
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| error(&e))?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(SignError::Crypto(
                tr("pdf-timestamp-response-too-large").to_string(),
            ));
        }
        let token = sign::timestamp::parse_response(&bytes, &query)?;
        let trusted = token.signer_certificate().is_some_and(|cert| {
            cert.may_timestamp()
                && platform::evaluate(
                    &cert,
                    &sign::timestamp::token_certs(&token.raw),
                    Some(token.gen_time),
                    false,
                )
                .trust
                    == platform::Trust::Trusted
        });
        if !trusted {
            return Err(SignError::Crypto(tr("pdf-timestamp-untrusted").to_string()));
        }
        Ok(bytes)
    }
}

pub(super) fn signed_bytes(
    bytes: Arc<Vec<u8>>,
    password: Option<&str>,
    identity: &DigitalId,
    options: SignOptions,
    timestamp: Option<&dyn TimestampAuthority>,
) -> gpui_kit::Result<Arc<Vec<u8>>> {
    let mut scratch = Session::new();
    let id = scratch.open("signing.pdf", None, bytes.clone(), password)?;
    let signed = match timestamp {
        Some(server) => scratch.sign_with_timestamp(id, identity, options, server)?,
        None => scratch.sign(id, identity, options)?,
    };
    if signed.len() <= bytes.len() || !signed.starts_with(bytes.as_slice()) {
        return Err(
            std::io::Error::other(tr("pdf-signature-incremental-required").to_string()).into(),
        );
    }
    scratch.check_save(id, &signed)?;
    Ok(signed)
}

struct SignJob {
    bytes: Arc<Vec<u8>>,
    password: Option<Zeroizing<String>>,
    owner_password: Option<Zeroizing<String>>,
    options: SignOptions,
    timestamp: Option<TimestampServer>,
    open: OpenContext,
}

impl SignJob {
    fn prepare(
        self,
        path: &Path,
        identity: &mut DigitalId,
    ) -> gpui_kit::Result<(PreparedDocument, Arc<Vec<u8>>)> {
        identity.chain = platform::evaluate(&identity.certificate, &[], None, false).certificates;
        // The engine keeps a successful owner unlock in its editor. Reapply
        // it to the worker's snapshot when it still unlocks these bytes.
        let owner = self
            .owner_password
            .as_deref()
            .map(String::as_str)
            .filter(|password| {
                pdfcraft_cos::Document::open_with_password(self.bytes.clone(), Some(password))
                    .ok()
                    .and_then(|document| document.permissions())
                    .is_some_and(|permissions| permissions.owner)
            });
        let password = owner.or_else(|| self.password.as_deref().map(String::as_str));
        let bytes = signed_bytes(
            self.bytes,
            password,
            identity,
            self.options,
            self.timestamp
                .as_ref()
                .map(|server| server as &dyn TimestampAuthority),
        )?;
        let prepared = self.open.prepare_open(
            super::super::file_name(path),
            Some(path.to_string_lossy().into_owned()),
            bytes.clone(),
            password,
        )?;
        Ok((prepared, bytes))
    }
}

impl Workspace {
    pub(super) fn certificate_controls(
        &self,
        doc: &Document,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let signing = &self.signing;
        let busy = signing.loading || signing.signing;
        let blocked = busy || !doc.allows_form_filling();
        let id = doc.id;
        let choosing = signing.listing && signing.identities.len() > 1;
        let fields: Vec<_> = doc
            .signatures
            .iter()
            .enumerate()
            .filter(|(_, field)| !field.signed && !field.doc_timestamp)
            .collect();
        tools::section(tr("pdf-certificate-signature"), p, cx)
            .gap(metrics::S6)
            .child(
                primary_button("pdf-place-certificate-signature", p, cx)
                    .w_full()
                    .label_text(
                        tr(if signing.loading {
                            "pdf-signature-loading-identities"
                        } else if signing.signing {
                            "pdf-signing-in-progress"
                        } else {
                            "pdf-sign-with-certificate"
                        }),
                        cx,
                    )
                    .disabled(blocked)
                    .on_click(cx.listener(|workspace, event: &ClickEvent, window, cx| {
                        let placing = Tool::Signature(SignatureTool::Certificate);
                        if workspace.tool == placing {
                            if event.click_count() == 1 {
                                workspace.status = None;
                                workspace.select_tool(Tool::Select, window, cx);
                            }
                            return;
                        }
                        workspace.start_certificate(Place::Box, window, cx);
                    })),
            )
            .when(
                self.tool == Tool::Signature(SignatureTool::Certificate),
                |body| body.child(hint("pdf-signature-region-required", p, cx)),
            )
            .when(signing.listing && signing.identities.is_empty(), |body| {
                body.child(
                    div()
                        .text_color(p.muted)
                        .child(tr("pdf-no-signing-identities")),
                )
            })
            .when(choosing && signing.selected.is_none(), |body| {
                body.child(hint("pdf-choose-certificate", p, cx))
            })
            .when(choosing, |body| {
                body.children(
                    signing
                        .identities
                        .iter()
                        .enumerate()
                        .filter_map(|(index, id)| {
                            let certificate = &id.as_ref()?.certificate;
                            Some(
                                way_to_sign(
                                    ("pdf-signing-identity", index),
                                    regular::DOCUMENT_SETTINGS,
                                    certificate.display_name().into(),
                                    p,
                                    cx,
                                )
                                .tooltip(certificate.display_name())
                                .selected(signing.selected == Some(index))
                                .disabled(blocked)
                                .on_click(cx.listener(
                                    move |workspace, _, window, cx| {
                                        workspace.signing.selected = Some(index);
                                        workspace.continue_certificate(window, cx);
                                    },
                                )),
                            )
                        }),
                )
            })
            .when(!fields.is_empty(), |body| {
                body.child(div().text_color(p.muted).child(tr("pdf-signature-field")))
                    .children(fields.into_iter().map(|(index, field)| {
                        let (name, page) = (field.field.clone(), field.page);
                        way_to_sign(
                            ("pdf-signature-field", index),
                            regular::DOCUMENT_EDIT,
                            name.clone().into(),
                            p,
                            cx,
                        )
                        .disabled(blocked)
                        .on_click(cx.listener(
                            move |workspace, _, window, cx| {
                                if let Some(page) = page {
                                    workspace.go_to(id, page, window, cx);
                                }
                                workspace.start_certificate(
                                    Place::Field(id, name.clone()),
                                    window,
                                    cx,
                                );
                            },
                        ))
                    }))
            })
            .child(
                way_to_sign(
                    "pdf-sign-invisible",
                    regular::DOCUMENT,
                    tr("pdf-sign-invisible"),
                    p,
                    cx,
                )
                .disabled(blocked)
                .on_click(cx.listener(|workspace, _, window, cx| {
                    workspace.start_certificate(Place::Invisible, window, cx);
                })),
            )
            .children(signing.timestamp.as_ref().map(|state| {
                tools::field(
                    tr("pdf-timestamp-server"),
                    input(state, cx)
                        .accessibility_id("pdf-timestamp-server")
                        .aria_label(tr("pdf-timestamp-server")),
                    p,
                    cx,
                )
            }))
    }

    fn start_certificate(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.signing.place = place;
        self.set_tool(Tool::Select);
        self.clear_signature_region();
        self.continue_certificate(window, cx);
    }

    /// Goes on to what signing still needs: the certificates, one of them,
    /// where the signature goes, and then the name of the copy.
    fn continue_certificate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.signing.identities.is_empty() {
            self.load_signing_identities(platform::identities, window, cx);
        } else if self.signing.selected.is_none() {
            self.signing.listing = true;
            cx.notify();
        } else if self.signing.place == Place::Box {
            self.begin_signature_placement(SignatureTool::Certificate, false, window, cx);
        } else {
            self.sign_copy(window, cx);
        }
    }

    /// Signs in the box drawn on the page, or in one of the usual size where
    /// the page was only clicked.
    pub(in crate::workspace) fn sign_in_region(
        &mut self,
        id: DocId,
        mut region: PageSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const LEAST: f32 = 12.;
        const USUAL: [f32; 2] = [200., 64.];
        let page = self
            .session
            .get(id)
            .and_then(|doc| doc.info.pages.get(region.page));
        let (Some(page), Some(tab)) = (page, self.documents.get_id(id)) else {
            return;
        };
        let size = [page.width, page.height];
        let drawn = |axis: usize| (region.end[axis] - region.start[axis]).abs() * size[axis];
        if drawn(0) < LEAST || drawn(1) < LEAST {
            for axis in 0..2 {
                let length = (USUAL[axis] / size[axis].max(1.)).min(1.);
                region.start[axis] = region.start[axis].clamp(0., 1. - length);
                region.end[axis] = region.start[axis] + length;
            }
        }
        tab.reader.select_region(region);
        self.sign_copy(window, cx);
    }

    fn clear_signature_region(&self) {
        if let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) {
            tab.reader.clear_selection();
        }
    }

    pub(super) fn load_signing_identities(
        &mut self,
        load: impl FnOnce() -> Result<Vec<DigitalId>, SignError> + Send + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.signing.loading || self.signing.signing {
            return;
        }
        let id = self.active;
        self.signing.loading = true;
        self.signing.listing = false;
        self.signing.identities.clear();
        self.signing.selected = None;
        let task = cx.background_executor().spawn(async move { load() });
        cx.spawn_in(window, async move |entity, cx| {
            let result = task.await;
            let _ = entity.update_in(cx, |workspace, window, cx| {
                workspace.signing.loading = false;
                match result {
                    Ok(ids) => {
                        workspace.signing.identities = ids.into_iter().map(Some).collect();
                        workspace.signing.listing = true;
                        if workspace.signing.identities.len() == 1 {
                            workspace.signing.selected = Some(0);
                        }
                        if !workspace.signing.identities.is_empty() && workspace.active == id {
                            workspace.continue_certificate(window, cx);
                        }
                    }
                    Err(error) => {
                        workspace.report_diagnostic(crate::workspace::diagnostics::Diagnostic::new(
                            shell::l10n::key("pdf-signing-store-unavailable"),
                            FluentArgs::new(),
                            error,
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn sign_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|id| self.documents.get_id(id)) else {
            return;
        };
        let Some(doc) = self
            .session
            .get(tab.id)
            .filter(|doc| doc.allows_form_filling())
        else {
            return;
        };
        let Some(index) = self.signing.selected.filter(|_| !self.signing.signing) else {
            return;
        };
        let id = doc.id;
        let generation = doc.edit_generation();
        let field = match &self.signing.place {
            Place::Field(owner, field)
                if *owner == id
                    && doc
                        .signatures
                        .iter()
                        .any(|sig| !sig.signed && sig.field == *field) =>
            {
                Some(field.clone())
            }
            _ => None,
        };
        let invisible = self.signing.place == Place::Invisible;
        let page = tab.reader.current().unwrap_or(0);
        let region = (!invisible && field.is_none())
            .then(|| {
                tab.reader.selection().and_then(|selection| {
                    let page = doc.info.pages.get(selection.page)?;
                    let rect = page.view_rect_to_user(selection.rect(page));
                    (rect[0] < rect[2] && rect[1] < rect[3])
                        .then_some((selection.page, rect.map(f64::from)))
                })
            })
            .flatten();
        if field.is_none() && region.is_none() && !invisible {
            self.begin_signature_placement(SignatureTool::Certificate, false, window, cx);
            return;
        }
        let (page, rect) = region.map_or((page, None), |(page, rect)| (page, Some(rect)));
        let server = self
            .signing
            .timestamp
            .as_ref()
            .map(|field| field.read(cx).value());
        let server = server
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty());
        let timestamp = match server.map(reqwest::Url::parse).transpose() {
            Ok(Some(url))
                if matches!(url.scheme(), "http" | "https")
                    && url.host().is_some()
                    && url.username().is_empty()
                    && url.password().is_none() =>
            {
                Some(TimestampServer(url))
            }
            Ok(None) => None,
            _ => {
                self.status = Some(tr("pdf-timestamp-invalid-url"));
                cx.notify();
                return;
            }
        };
        let bytes = match self.session.save_bytes(id) {
            Ok(bytes) if bytes.starts_with(doc.saved_bytes().as_slice()) => bytes,
            Ok(_) => {
                self.status = Some(tr("pdf-signature-incremental-required"));
                cx.notify();
                return;
            }
            Err(error) => {
                self.signing_error(error);
                cx.notify();
                return;
            }
        };
        let job = SignJob {
            bytes,
            password: doc.password.clone().map(Zeroizing::new),
            owner_password: doc
                .permissions()
                .filter(|permission| permission.owner)
                .and_then(|_| self.signing.owner_passwords.get(&id))
                .cloned(),
            options: SignOptions {
                field,
                page,
                rect,
                date: self.session.signing_date(),
                appearance_labels: sign::AppearanceLabels {
                    signed_by: tr("pdf-digitally-signed-by").to_string(),
                    date: format!("{} ", tr("pdf-signature-date")),
                    ..Default::default()
                },
                ..Default::default()
            },
            timestamp,
            open: self.session.open_context(),
        };
        let mut args = FluentArgs::new();
        args.set(
            "name",
            tab.path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        );
        let suggested_name = tr_args("pdf-signed-filename", &args);
        let response = ask_new_path(
            tab.path.parent().unwrap_or(Path::new(".")),
            Some(&suggested_name),
            cx,
        );
        let Some(mut identity) = self
            .signing
            .identities
            .get_mut(index)
            .and_then(Option::take)
        else {
            return;
        };
        self.signing.signing = true;
        let server = server.map(str::to_owned);
        cx.spawn_in(window, async move |entity, cx| {
            let Ok(Some(mut path)) = response.await else {
                let _ = entity.update(cx, |workspace, cx| {
                    workspace.status = None;
                    workspace.end_signature_job(index, identity, cx)
                });
                return;
            };
            let ready = entity.update_in(cx, |workspace, window, cx| -> gpui_kit::Result<_> {
                path = named_pdf(path.clone())?;
                let target = workspace.signature_target(id, generation, &path)?;
                let expected = publish::file_identity(&target)?;
                workspace.change_settings(
                    |settings| settings.timestamp_server = server,
                    window,
                    cx,
                );
                workspace.status = Some(tr("pdf-signing-in-progress"));
                cx.notify();
                Ok((target, expected))
            });
            let (target, expected) = match ready {
                Ok(Ok(ready)) => ready,
                Ok(Err(error)) => {
                    let _ = entity.update(cx, |workspace, cx| {
                        workspace.signing_error(error);
                        workspace.end_signature_job(index, identity, cx);
                    });
                    return;
                }
                Err(_) => return,
            };
            let (identity, signed) = cx
                .background_executor()
                .spawn(async move {
                    let result = job
                        .prepare(&target, &mut identity)
                        .map(|prepared| (target, prepared));
                    (identity, result)
                })
                .await;
            let _ = entity.update(cx, |workspace, cx| {
                match signed.and_then(|(target, (prepared, bytes))| {
                    let current_target = workspace.signature_target(id, generation, &path)?;
                    if target != current_target {
                        return Err(std::io::Error::other(
                            tr("pdf-signature-target-changed").to_string(),
                        )
                        .into());
                    }
                    let directory = workspace.publish_directory()?;
                    match publish::Publisher::new(&directory).write(
                        &target,
                        expected.as_ref(),
                        |file| std::io::Write::write_all(file, &bytes),
                    )? {
                        publish::Publish::Changed { .. } => {
                            return Err(std::io::Error::other(
                                tr("pdf-signature-target-changed").to_string(),
                            )
                            .into());
                        }
                        publish::Publish::Written {
                            identity,
                            conflict,
                            cleanup_error,
                        } => {
                            if let Some(copy) = conflict {
                                workspace.note_publish_conflict(&target, &copy);
                            }
                            if let Some(error) = cleanup_error {
                                workspace.note_publish_error(&target, error);
                            }
                            workspace.install_pdf(target, prepared, bytes, identity, cx);
                        }
                    }
                    workspace.set_tool(Tool::Select);
                    Ok(())
                }) {
                    Ok(()) => workspace.status = Some(tr("pdf-signed-and-saved")),
                    Err(error) => workspace.signing_error(error),
                }
                workspace.end_signature_job(index, identity, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn signature_target(
        &self,
        id: DocId,
        generation: u64,
        path: &Path,
    ) -> gpui_kit::Result<PathBuf> {
        if self
            .session
            .get(id)
            .is_none_or(|doc| doc.edit_generation() != generation)
        {
            return Err(
                std::io::Error::other(tr("pdf-signature-target-changed").to_string()).into(),
            );
        }
        let target = super::super::editing::atomic_target(path)?;
        if self.documents.iter().any(|tab| {
            super::super::editing::atomic_target(&tab.path).is_ok_and(|open| open == target)
        }) {
            return Err(std::io::Error::other(tr("pdf-signature-copy-path").to_string()).into());
        }
        Ok(target)
    }

    fn end_signature_job(&mut self, index: usize, identity: DigitalId, cx: &mut Context<Self>) {
        self.signing.identities[index] = Some(identity);
        self.signing.signing = false;
        self.signing.place = Place::Box;
        for tab in self.documents.iter() {
            if tab.reader.selection().is_some() {
                tab.reader.clear_selection();
            }
        }
        cx.notify();
    }

    fn signing_error(&mut self, error: impl std::fmt::Display) {
        self.report_diagnostic(crate::workspace::diagnostics::Diagnostic::new(
            shell::l10n::key("pdf-sign-error"),
            FluentArgs::new(),
            error,
        ));
    }
}
