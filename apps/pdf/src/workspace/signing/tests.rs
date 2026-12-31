use std::{fs, sync::Arc};

use gpui_kit::TestAppContext;

use pdfcraft_engine::{
    Edit, Session, SignOptions,
    sign::{self, Certificate, DigitalId, Time},
};

use super::{
    super::{Panel, panels::tests::open_panel},
    certify::signed_bytes,
    platform::Chain,
    validation::{Report, ValidationInput, Verdict},
};

fn identity(name: &str) -> DigitalId {
    let key = sign::PrivateKey::generate_p256().unwrap();
    let name = sign::Name::build(name, "", "", "", "");
    let start = Time::from_unix(1_577_836_800); // 2020-01-01
    let certificate = Certificate::self_signed(&name, &key, start, 30, &[1]).unwrap();
    DigitalId {
        key,
        certificate,
        chain: Vec::new(),
        friendly_name: None,
    }
}

fn blank() -> Arc<Vec<u8>> {
    Session::new().create_blank(612., 792., 1).unwrap()
}

fn visible() -> SignOptions {
    SignOptions {
        rect: Some([78., 504., 305., 572.]),
        ..Default::default()
    }
}

fn reports(
    bytes: Arc<Vec<u8>>,
    evaluate: impl Fn(&Certificate, &[Certificate], Option<Time>, bool) -> Chain,
) -> Vec<Report> {
    let mut session = Session::new();
    let id = session.open("fixture.pdf", None, bytes, None).unwrap();
    ValidationInput::new(session.get(id).unwrap()).validate(false, evaluate)
}

fn altered_revision(signed: Arc<Vec<u8>>) -> Arc<Vec<u8>> {
    let mut doc = pdfcraft_cos::Document::open_with_password(signed.clone(), None).unwrap();
    let page = doc
        .scan_objects()
        .find(|(_, object)| {
            object
                .as_dict()
                .is_some_and(|dict| dict.name(b"Type") == Some(b"Page"))
        })
        .unwrap()
        .0;
    let mut dict = doc.get(page).as_dict().unwrap().clone();
    use pdfcraft_cos::{Dict, Object, Stream};
    let mark = doc.add(Object::Stream(Stream {
        dict: Dict::new(),
        raw: b"q 0.68 0.12 0.12 RG 1.5 w 78 581 m 535 581 l S Q"
            .to_vec()
            .into(),
    }));
    let mut contents = Vec::new();
    if let Some(value) = dict.get(b"Contents") {
        if let Some(streams) = doc.resolve(value).as_array() {
            contents.extend_from_slice(streams);
        } else {
            contents.push(value.clone());
        }
    }
    contents.push(Object::Ref(mark));
    dict.set(b"Contents".to_vec(), Object::Array(contents));
    doc.set(page, Object::Dict(dict));
    let bytes = pdfcraft_cos::write_incremental(&doc, &Default::default()).unwrap();
    assert!(bytes.starts_with(signed.as_slice()));
    Arc::new(bytes)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::{fs, path::PathBuf, process::Command};

    use security_framework::{
        certificate::SecCertificate,
        item::Location,
        key::{Algorithm, GenerateKeyOptions, KeyType, SecKey},
        os::macos::keychain::CreateOptions,
    };

    use super::*;
    use crate::workspace::signing::platform::Trust;
    use sign::{DigestAlg, Modification, PrivateKey, PublicKey, SignError, der, keys::ExternalKey};

    struct TestKey(SecKey);

    impl ExternalKey for TestKey {
        fn sign(&self, digest: DigestAlg, message: &[u8]) -> Result<Vec<u8>, SignError> {
            assert_eq!(digest, DigestAlg::Sha256);
            self.0
                .create_signature(Algorithm::ECDSASignatureMessageX962SHA256, message)
                .map_err(|error| SignError::Crypto(error.to_string()))
        }
    }

    struct TemporaryKeychain {
        path: PathBuf,
        directory: tempfile::TempDir,
    }

    impl TemporaryKeychain {
        fn create() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let path = directory
                .path()
                .canonicalize()
                .unwrap()
                .join("signing.keychain");
            assert!(path.starts_with(std::env::temp_dir().canonicalize().unwrap()));
            // Security only adds login and system keychains to the search list
            // when creating a file keychain. Use a private path and explicit
            // keychain arguments for every operation.
            assert!(!path.to_string_lossy().contains("/login.keychain"));
            assert_ne!(path, PathBuf::from("/Library/Keychains/System.keychain"));
            let chain = CreateOptions::new()
                .password("temporary-test-keychain")
                .create(&path)
                .unwrap();
            let key = SecKey::new(
                GenerateKeyOptions::default()
                    .set_key_type(KeyType::ec_sec_prime_random())
                    .set_size_in_bits(256)
                    .set_location(Location::FileKeychain(chain.clone())),
            )
            .unwrap();
            let public = key.public_key().unwrap().external_representation().unwrap();
            let spki = der::seq(&[
                &der::seq(&[
                    &der::oid("1.2.840.10045.2.1"),
                    &der::oid("1.2.840.10045.3.1.7"),
                ]),
                &der::bit_string(public.bytes()),
            ]);
            let public = PublicKey::from_spki(&der::Tlv::parse_all(&spki).unwrap()).unwrap();
            let key = PrivateKey::external(public, Arc::new(TestKey(key)));
            let certificate = Certificate::self_signed(
                &sign::Name::build("Morgan Rivera", "", "", "", ""),
                &key,
                Time::from_unix(1_577_836_800),
                30,
                &[1],
            )
            .unwrap();
            SecCertificate::from_der(&certificate.raw)
                .unwrap()
                .add_to_keychain(Some(chain))
                .unwrap();
            // TempDir removes the file. SecKeychainDelete also updates account
            // preferences and is unnecessary for a keychain outside the list.
            Self { path, directory }
        }

        fn identity(&self) -> DigitalId {
            let mut ids = sign::keychain::identities(Some(&self.path)).unwrap();
            assert_eq!(ids.len(), 1);
            ids.remove(0)
        }
    }

    #[test]
    #[ignore = "requires a separate layout-capture binary and a capture output directory"]
    fn capture_certificate_signing() {
        let binary = std::env::var_os("PDF_CAPTURE_BINARY").expect("PDF_CAPTURE_BINARY");
        let output = std::path::PathBuf::from(
            std::env::var_os("PDF_CAPTURE_OUTPUT").expect("PDF_CAPTURE_OUTPUT"),
        );
        let keychain = TemporaryKeychain::create();
        // Cargo can replace the default binary path when a regular build
        // finishes. Copy and check the exact executable before starting it.
        let executable = keychain.directory.path().join("pdf-reader-capture");
        fs::copy(binary, &executable).unwrap();
        const CAPTURE_MARKER: &[u8] = b"PDF_CAPTURE_KEYCHAIN";
        assert!(
            fs::read(&executable)
                .unwrap()
                .windows(CAPTURE_MARKER.len())
                .any(|bytes| bytes == CAPTURE_MARKER),
            "PDF_CAPTURE_BINARY needs the layout-capture feature",
        );
        fs::create_dir_all(&output).unwrap();
        let id = keychain.identity();
        let mut session = Session::new();
        let doc = session
            .open("Service agreement.pdf", None, blank(), None)
            .unwrap();
        for (y, size, bold, text) in [
            (78., 24., true, "Service agreement"),
            (
                132.,
                13.,
                false,
                "Northstar Studio and Harbor Workshop agree to the scope below.",
            ),
            (169., 13., true, "Project delivery"),
            (
                191.,
                13.,
                false,
                "Deliver the approved workshop materials by 15 December.",
            ),
        ] {
            session
                .apply(
                    doc,
                    Edit::AddText {
                        page: 0,
                        text: pdfcraft_engine::AddedText {
                            rect: [78., 754. - y, 535., 792. - y],
                            text: text.into(),
                            size,
                            bold,
                            ..Default::default()
                        },
                    },
                )
                .unwrap();
        }
        let unsigned = session.save_bytes(doc).unwrap();
        let signed = signed_bytes(unsigned.clone(), None, &id, visible(), None).unwrap();
        let altered = altered_revision(signed.clone());
        let anchor = keychain.directory.path().join("signer.der");
        fs::write(&anchor, &id.certificate.raw).unwrap();
        for (case, name, bytes, trusted) in [
            ("signing", "Service agreement.pdf", &unsigned, false),
            ("valid", "Service agreement signed.pdf", &signed, true),
            ("altered", "Service agreement amended.pdf", &altered, true),
            ("untrusted", "Service agreement signed.pdf", &signed, false),
        ] {
            let path = keychain.directory.path().join(name);
            fs::write(&path, bytes.as_slice()).unwrap();
            let scene = if case == "signing" {
                "digital-signature"
            } else {
                "signature-verdict"
            };
            for theme in ["light", "dark"] {
                let filename = format!("{case}-{theme}.png");
                let png = keychain.directory.path().join(&filename);
                let mut command = Command::new(&executable);
                command
                    .arg(&path)
                    .env("PDF_CAPTURE_KEYCHAIN", &keychain.path)
                    .env("PDF_CAPTURE_SCENE", scene)
                    .env("PDF_CAPTURE_THEME", theme)
                    .env("PDF_LAYOUT_CAPTURE", &png)
                    .env_remove("PDF_CAPTURE_MODE")
                    .env_remove("PDF_CAPTURE_CERTIFICATE");
                if trusted {
                    command.env("PDF_CAPTURE_CERTIFICATE", &anchor);
                }
                let run = command.output().unwrap();
                assert!(
                    run.status.success() && png.is_file(),
                    "{}",
                    String::from_utf8_lossy(&run.stderr)
                );
                fs::copy(png, output.join(filename)).unwrap();
            }
        }
    }

    #[test]
    fn signs_and_validates_two_incremental_revisions_with_a_temporary_keychain() {
        let keychain = TemporaryKeychain::create();
        let id = keychain.identity();
        let trust = |cert: &Certificate, _: &[Certificate], _: Option<Time>, online: bool| {
            assert!(!online);
            Chain {
                trust: if cert.raw == id.certificate.raw {
                    Trust::Trusted
                } else {
                    Trust::Untrusted
                },
                ..Default::default()
            }
        };
        let empty = blank();
        let signed = signed_bytes(empty.clone(), None, &id, visible(), None).unwrap();
        assert!(signed.starts_with(empty.as_slice()));
        let initial = reports(signed.clone(), trust);
        assert!(
            initial[0].verdict == Verdict::Valid,
            "{:?}",
            initial[0].info.details
        );
        assert_eq!(initial[0].info.signed_len, signed.len());
        assert_eq!(
            initial[0].info.sub_filter.as_deref(),
            Some("ETSI.CAdES.detached")
        );
        assert!(initial[0].info.visible);

        let second = signed_bytes(signed.clone(), None, &id, SignOptions::default(), None).unwrap();
        assert!(second.starts_with(signed.as_slice()));
        let twice = reports(second, trust);
        assert_eq!(twice.len(), 2);
        assert!(twice.iter().all(|report| report.verdict == Verdict::Valid));
        assert!(matches!(
            twice[0].info.modification,
            Modification::Allowed(_)
        ));
        assert_eq!(twice[0].info.signed_len, signed.len());
        assert!(!twice[1].info.visible);

        let untrusted = reports(signed.clone(), |_, _, _, online| {
            assert!(!online);
            Chain {
                trust: Trust::Untrusted,
                ..Default::default()
            }
        });
        assert!(untrusted[0].verdict == Verdict::Untrusted);

        let changed = altered_revision(signed.clone());
        let altered = reports(changed.clone(), trust);
        assert!(
            altered[0].verdict == Verdict::Altered,
            "{:?}",
            altered[0].info.details
        );
        assert_eq!(&changed[..altered[0].info.signed_len], signed.as_slice());
        assert!(matches!(
            altered[0].info.modification,
            Modification::Disallowed(_)
        ));

        // Modify a signed, semantically insignificant byte so the document
        // still opens but no longer matches the digest.
        let mut tampered = signed.as_ref().clone();
        let header = tampered.iter().position(|byte| *byte == b'\n').unwrap() + 1;
        tampered[header + 2] ^= 1;
        let tampered = reports(Arc::new(tampered), trust);
        assert!(
            tampered[0].verdict == Verdict::Altered,
            "{:?}",
            tampered[0].info.details
        );
    }
}

#[test]
fn pending_edits_are_in_the_signed_copy_and_keep_their_undo_history() {
    let mut session = Session::new();
    let source = blank();
    let doc = session
        .open("editable.pdf", None, source.clone(), None)
        .unwrap();
    let edit = Edit::RotatePages {
        pages: vec![0],
        degrees: 90,
    };
    session.apply(doc, edit).unwrap();
    let working = session.save_bytes(doc).unwrap();
    assert!(working.starts_with(source.as_slice()));
    let signed = signed_bytes(
        working.clone(),
        None,
        &identity("Morgan Rivera"),
        visible(),
        None,
    )
    .unwrap();
    assert!(signed.starts_with(working.as_slice()));
    let copy = session.open("signed.pdf", None, signed, None).unwrap();
    assert_eq!(session.get(copy).unwrap().info.pages[0].rotation, 90);
    session.undo(doc).unwrap();
    assert_eq!(session.save_bytes(doc).unwrap(), source);
    session.redo(doc).unwrap();
    assert_eq!(session.get(doc).unwrap().info.pages[0].rotation, 90);
}

#[gpui_kit::test]
fn places_a_typed_signature_and_saves_a_digitally_signed_copy(cx: &mut TestAppContext) {
    use gpui_kit::{Context, point, prelude::*, px, test::TestWindowExt as _};

    fn update(
        cx: &mut TestAppContext,
        workspace: &gpui_kit::Entity<super::Workspace>,
        apply: impl FnOnce(&mut super::Workspace, &mut Context<super::Workspace>),
    ) {
        cx.update(|cx| workspace.update(cx, apply));
    }

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Agreement.pdf");
    let copy = directory.path().join("Signed.pdf");
    let bytes = blank();
    fs::write(&path, bytes.as_slice()).unwrap();
    let workspace = super::super::tests::open(cx);
    update(cx, &workspace, |workspace, cx| {
        workspace.open_path(path.clone(), cx)
    });
    let window = cx.windows()[0];
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        open_panel(Panel::Sign, window, cx);
        window.render_frame(cx);
        window.input("Ada Finch", cx);
        window.click("pdf-place-signature", cx);
        assert_eq!(
            workspace.read(cx).tool,
            crate::tool::Tool::Signature(crate::tool::SignatureTool::Typed)
        );
        window.render_frame(cx);
        window.click_at(("pdf-page", 0_usize), point(px(60.), px(100.)), cx);
        assert_eq!(workspace.read(cx).tool, crate::tool::Tool::Select);
    })
    .unwrap();

    let identity = identity("Ada Finch");

    update(cx, &workspace, |workspace, cx| {
        let id = workspace.active.unwrap();
        let doc = workspace.session.get(id).unwrap();
        assert!(
            doc.info
                .annotations
                .iter()
                .any(|annotation| annotation.fill_sign)
        );
        workspace.undo_redo(false, cx);
        assert!(
            workspace
                .session
                .get(id)
                .unwrap()
                .info
                .annotations
                .is_empty()
        );
        workspace.undo_redo(true, cx);
        assert!(
            workspace
                .session
                .get(id)
                .unwrap()
                .info
                .annotations
                .iter()
                .any(|annotation| annotation.fill_sign)
        );

        assert_eq!(
            workspace.session.save_bytes(id).unwrap().get(..bytes.len()),
            Some(bytes.as_slice())
        );
        workspace.signing.identities = vec![Some(identity)];
        workspace.signing.selected = Some(0);
    });

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("pdf-place-certificate-signature", cx);
        assert_eq!(
            workspace.read(cx).tool,
            crate::tool::Tool::Signature(crate::tool::SignatureTool::Certificate)
        );
        window.render_frame(cx);
        let page = window.find(("pdf-page", 0_usize)).bounds();
        window.drag(
            page.origin + point(px(60.), px(140.)),
            page.origin + point(px(260.), px(215.)),
            cx,
        );
        // The box is all it needs: the name of the copy is asked at once.
        assert_eq!(workspace.read(cx).tool, crate::tool::Tool::Select);
        assert!(workspace.read(cx).signing.signing);
    })
    .unwrap();
    cx.simulate_new_path_selection(|_| Some(copy.clone()));
    cx.run_until_parked();

    update(cx, &workspace, |workspace, cx| {
        let id = workspace.active.unwrap();
        let doc = workspace.session.get(id).unwrap();
        assert!(!doc.dirty);
        assert!(doc.signatures.iter().any(|signature| signature.signed
            && signature.visible
            && signature.signer.as_deref() == Some("Ada Finch")));
        let source = workspace
            .documents
            .iter()
            .find(|tab| tab.path == path)
            .unwrap()
            .id;
        assert_ne!(source, id);
        assert_eq!(fs::read(&path).unwrap(), bytes.as_slice());
        let saved = fs::read(&copy).unwrap();
        assert!(saved.starts_with(bytes.as_slice()));

        workspace.activate_document(source, cx);
        assert!(
            workspace
                .session
                .get(source)
                .unwrap()
                .undo_label()
                .is_some()
        );
        workspace.undo_redo(false, cx);
        assert_eq!(workspace.session.save_bytes(source).unwrap(), bytes);
        workspace.undo_redo(true, cx);
        assert!(
            workspace
                .session
                .get(source)
                .unwrap()
                .info
                .annotations
                .iter()
                .any(|annotation| annotation.fill_sign)
        );
        let mut reopened = Session::new();
        let signed = reopened
            .open("Signed.pdf", None, saved.into(), None)
            .unwrap();
        let doc = reopened.get(signed).unwrap();
        assert!(doc.signatures.iter().any(|signature| signature.signed));
        assert!(
            doc.info
                .annotations
                .iter()
                .any(|annotation| annotation.fill_sign)
        );
    });
}

#[gpui_kit::test]
fn signs_an_encrypted_pdf_after_the_reader_unlocks_owner_permissions(cx: &mut TestAppContext) {
    use gpui_kit::{AppContext as _, test::TestWindowExt as _};
    use pdfcraft_engine::Protection;

    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("Restricted.pdf");
    let copy = directory.path().join("Signed.pdf");
    let password = "temporary PDF permissions password";
    let mut engine = Session::new();
    let id = engine.open("Restricted.pdf", None, blank(), None).unwrap();
    engine
        .apply(
            id,
            Edit::Protect(Protection {
                permissions_password: Some(password.into()),
                ..Default::default()
            }),
        )
        .unwrap();
    let encrypted = engine.save_bytes(id).unwrap();
    fs::write(&source, encrypted.as_slice()).unwrap();

    let workspace = super::super::tests::open(cx);
    cx.update(|cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_path(source, cx);
            let doc = workspace.session.get(workspace.active.unwrap()).unwrap();
            assert!(!doc.allows_form_filling());
            workspace.signing.identities = vec![Some(identity("Test signer"))];
            workspace.signing.selected = Some(0);
        });
    });
    let window = cx.windows()[0];
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        open_panel(Panel::Protect, window, cx);
        window.render_frame(cx);
        window.click("pdf-owner-unlock", cx);
        window.render_frame(cx);
        window.input(password, cx);
        window.click("pdf-apply-legal", cx);
        window.render_frame(cx);
        open_panel(Panel::Sign, window, cx);
        window.render_frame(cx);
        window.click("pdf-sign-invisible", cx);
    })
    .unwrap();
    cx.simulate_new_path_selection(|_| Some(copy.clone()));
    cx.run_until_parked();
    cx.read(|cx| {
        let workspace = workspace.read(cx);
        let doc = workspace.session.get(workspace.active.unwrap()).unwrap();
        assert!(doc.info.encrypted && doc.is_signed());
        assert!(doc.permissions().unwrap().owner);
    });
    let signed = fs::read(&copy).unwrap();
    assert!(signed.starts_with(encrypted.as_slice()));
}

#[gpui_kit::test]
fn initials_and_signature_image_arm_and_place_once(cx: &mut TestAppContext) {
    use crate::tool::{SignatureTool, Tool};
    use gpui_kit::{AppContext as _, point, px, test::TestWindowExt};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Placement.pdf");
    let original = blank();
    fs::write(&path, original.as_slice()).unwrap();
    let workspace = super::super::tests::open(cx);
    cx.update(|cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.session = Session::new().with_clock(|| 1_700_000_000);
            workspace.open_path(path, cx);
        });
    });
    cx.update_window(cx.windows()[0], |_, window, cx| {
        window.render_frame(cx);
        open_panel(Panel::Sign, window, cx);
        window.render_frame(cx);
        window.input("AF", cx);
        workspace.update(cx, |workspace, cx| {
            let png = include_bytes!("../../../tests/fixtures/picture.png");
            workspace.signing.image =
                Some(pdfcraft_engine::SignatureImage::from_bytes(png).unwrap());
            cx.notify();
        });
        window.render_frame(cx);
        for (command, kind) in [
            ("pdf-initials-tool", SignatureTool::Initials),
            ("pdf-place-signature-image", SignatureTool::Image),
        ] {
            window.click(command, cx);
            assert_eq!(workspace.read(cx).tool, Tool::Signature(kind));
            window.render_frame(cx);
            window.press("escape", cx);
            assert_eq!(workspace.read(cx).tool, Tool::Select);
            window.render_frame(cx);
            window.click(command, cx);
            window.render_frame(cx);
            window.click_at(("pdf-page", 0_usize), point(px(87.), px(130.)), cx);
            assert_eq!(workspace.read(cx).tool, Tool::Select);
            workspace.update(cx, |workspace, cx| {
                let id = workspace.active.unwrap();
                let doc = workspace.session.get(id).unwrap();
                assert_eq!(doc.undo_depth(), 1);
                assert!(doc.info.annotations.iter().any(|a| a.fill_sign));
                let placed = workspace.session.save_bytes(id).unwrap();
                assert!(placed.starts_with(&original));
                workspace.undo_redo(false, cx);
                assert_eq!(workspace.session.save_bytes(id).unwrap(), original);
                workspace.undo_redo(true, cx);
                assert_eq!(workspace.session.save_bytes(id).unwrap(), placed);
                workspace.undo_redo(false, cx);
            });
            window.render_frame(cx);
        }
    })
    .unwrap();
}

mod trust;
