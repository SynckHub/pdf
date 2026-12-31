use std::{path::Path, process::Command, time::SystemTime};

use sign::{DigestAlg, PrivateKey, SignError, TimestampAuthority, der, dss, timestamp, x509};

use super::*;

struct Authority(DigitalId, Time);

impl TimestampAuthority for Authority {
    fn timestamp(&self, request: &[u8]) -> Result<Vec<u8>, SignError> {
        let query = timestamp::parse_request(request)?;
        let time = self.1;
        // RFC 3161 requires GeneralizedTime even for years that fit UTCTime.
        let utc = format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}Z",
            time.year, time.month, time.day, time.hour, time.minute, time.second
        );
        let mut fields = vec![
            der::int(1),
            der::oid(query.policy.as_deref().unwrap_or("1.2.3.4")),
            der::seq(&[&query.digest.algorithm(), &der::octets(&query.imprint)]),
            der::int(1),
            der::tlv(der::tag::GENERALIZED_TIME, utc.as_bytes()),
        ];
        fields.extend(query.nonce.map(der::int));
        let info = der::seq(&fields.iter().map(Vec::as_slice).collect::<Vec<_>>());
        let token = sign::cms::sign_encapsulated(
            &self.0.key,
            &self.0.certificate,
            &self.0.chain,
            DigestAlg::Sha256,
            "1.2.840.113549.1.9.16.1.4", // id-ct-TSTInfo
            &info,
        )?;
        Ok(der::seq(&[&der::seq(&[&der::int(0)]), &token]))
    }
}

fn extension(oid: &str, value: &[u8]) -> Vec<u8> {
    der::seq(&[&der::oid(oid), &der::boolean(true), &der::octets(value)])
}

fn issue(
    serial: u64,
    name: &str,
    from: Time,
    until: Time,
    issuer: Option<&DigitalId>,
    extra: Option<Vec<u8>>,
) -> DigitalId {
    let name = sign::Name::build(name, "", "", "", "");
    let key = PrivateKey::generate_p256().unwrap();
    let signer = issuer.map_or(&key, |issuer| &issuer.key);
    let subject = &name.raw;
    let authority = issuer.map_or(subject, |issuer| &issuer.certificate.subject.raw);
    let alg = signer.signature_algorithm(DigestAlg::Sha256);
    let usage = if issuer.is_none() {
        [1, 0x06]
    } else {
        [7, 0x80]
    };
    let mut extensions = vec![extension(
        "2.5.29.15",
        &der::tlv(der::tag::BIT_STRING, &usage),
    )];
    if issuer.is_none() {
        extensions.push(extension("2.5.29.19", &der::seq(&[&der::boolean(true)])));
    }
    extensions.extend(extra);
    let encoded = extensions.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let tbs = der::seq(&[
        &der::explicit(0, &der::int(2)),
        &der::int(serial),
        &alg,
        authority,
        &der::seq(&[&from.encode(), &until.encode()]),
        subject,
        &key.public_key().spki(),
        &der::explicit(3, &der::seq(&encoded)),
    ]);
    let signature = signer.sign(DigestAlg::Sha256, &tbs).unwrap();
    DigitalId {
        key,
        certificate: Certificate::parse(&der::seq(&[&tbs, &alg, &der::bit_string(&signature)]))
            .unwrap(),
        chain: issuer
            .map(|issuer| issuer.certificate.clone())
            .into_iter()
            .collect(),
        friendly_name: None,
    }
}

fn crl(
    issuer: &DigitalId,
    this_update: Time,
    next_update: Time,
    revoked: Option<&Certificate>,
) -> Vec<u8> {
    let alg = issuer.key.signature_algorithm(DigestAlg::Sha256);
    let issued = this_update.encode();
    let next = next_update.encode();
    let mut fields = vec![
        alg.as_slice(),
        issuer.certificate.subject.raw.as_slice(),
        &issued,
        &next,
    ];
    let entries;
    if let Some(cert) = revoked {
        entries = der::seq(&[&der::seq(&[&der::uint(&cert.serial), &issued])]);
        fields.push(&entries);
    }
    let tbs = der::seq(&fields);
    let signature = issuer.key.sign(DigestAlg::Sha256, &tbs).unwrap();
    der::seq(&[&tbs, &alg, &der::bit_string(&signature)])
}

struct Fixtures {
    root: DigitalId,
    signer: DigitalId,
    expired_signer: DigitalId,
    timestamp: Time,
    signed: Arc<Vec<u8>>,
    changed: Arc<Vec<u8>>,
    tampered: Arc<Vec<u8>>,
    expired: Arc<Vec<u8>>,
    revoked: Arc<Vec<u8>>,
    good: Arc<Vec<u8>>,
    revoked_crl: Vec<u8>,
}

impl Fixtures {
    fn new() -> Self {
        let now = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64;
        let time = |offset| Time::from_unix(now + offset);
        let yesterday = time(-86_400);
        let tomorrow = time(86_400);
        let root = issue(1, "Test CA", yesterday, tomorrow, None, None);
        let signer = issue(2, "Test Signer", yesterday, tomorrow, Some(&root), None);
        let tsa = issue(
            3,
            "Test TSA",
            yesterday,
            tomorrow,
            Some(&root),
            Some(extension(
                "2.5.29.37",
                &der::seq(&[&der::oid("1.3.6.1.5.5.7.3.8")]),
            )),
        );
        let expired_signer = issue(4, "Test Expired", yesterday, time(-3600), Some(&root), None);
        let timestamp = time(-5);
        let signed = signed_bytes(
            blank(),
            None,
            &signer,
            visible(),
            Some(&Authority(tsa, timestamp)),
        )
        .unwrap();
        let expired = signed_bytes(blank(), None, &expired_signer, visible(), None).unwrap();
        let changed = altered_revision(signed.clone());
        let mut tampered = signed.as_ref().clone();
        let header = tampered.iter().position(|byte| *byte == b'\n').unwrap() + 1;
        tampered[header + 2] ^= 1;
        let revoked_crl = crl(&root, yesterday, tomorrow, Some(&signer.certificate));
        let with_evidence = |crl| {
            Arc::new(
                dss::embed(
                    &pdfcraft_cos::Document::open(signed.clone()).unwrap(),
                    &dss::Evidence {
                        crls: vec![crl],
                        ..Default::default()
                    },
                )
                .unwrap(),
            )
        };
        let revoked = with_evidence(revoked_crl.clone());
        let good = with_evidence(crl(&root, yesterday, tomorrow, None));
        Self {
            root,
            signer,
            expired_signer,
            timestamp,
            signed,
            changed,
            tampered: tampered.into(),
            expired,
            revoked,
            good,
            revoked_crl,
        }
    }

    fn validate(&self) {
        use super::super::platform::evaluate_with_test_roots;

        for (bytes, verdict, known) in [
            (&self.signed, Verdict::Valid, false),
            (&self.changed, Verdict::Altered, false),
            (&self.tampered, Verdict::Altered, false),
            (&self.expired, Verdict::Expired, false),
            (&self.revoked, Verdict::Revoked, true),
            (&self.good, Verdict::Valid, true),
        ] {
            let result = reports(bytes.clone(), |leaf, chain, at, online| {
                assert!(!online);
                evaluate_with_test_roots(
                    leaf,
                    chain,
                    at,
                    std::slice::from_ref(&self.root.certificate),
                )
            });
            assert_eq!(result.len(), 1);
            let report = &result[0];
            assert_eq!(
                report.verdict.label(),
                verdict.label(),
                "{:?} {:?}",
                report.trust_detail,
                report.info.details
            );
            assert_eq!(report.revocation_known, known);
            if [&self.signed, &self.changed, &self.revoked, &self.good].contains(&bytes) {
                assert_eq!(report.info.timestamp_time, Some(self.timestamp));
                assert_eq!(report.info.signed_len, self.signed.len());
                assert_eq!(&bytes[..report.info.signed_len], self.signed.as_slice());
            }
        }
        let untrusted = reports(self.signed.clone(), |leaf, chain, at, online| {
            assert!(!online);
            evaluate_with_test_roots(leaf, chain, at, &[])
        });
        let diagnostic = untrusted[0].diagnostic();
        assert_eq!(diagnostic.key, "pdf-signature-untrusted");
        assert_eq!(diagnostic.args.get("signer"), Some(&"Test Signer".into()));
        assert_eq!(
            diagnostic.args.get("revision"),
            Some(&untrusted[0].info.revision.into())
        );
        assert!(!diagnostic.detail().is_empty());
        assert_eq!(untrusted[0].info.timestamp_time, None);

        let unavailable = reports(self.signed.clone(), |_, _, _, online| {
            assert!(!online);
            Chain::default()
        });
        assert!(unavailable[0].verdict == Verdict::Unknown);
        assert!(!unavailable[0].revocation_known);
        assert_eq!(unavailable[0].info.signed_len, self.signed.len());
    }
}

#[test]
fn isolated_ca_and_tsa_cover_trust_revocation_and_exact_revision() {
    Fixtures::new().validate();
}

fn write_cms_inputs(path: &Path, pdf: &Arc<Vec<u8>>) {
    let document = pdfcraft_cos::Document::open(pdf.clone()).unwrap();
    let signature = document
        .scan_objects()
        .find_map(|(_, object)| {
            object
                .as_dict()
                .filter(|dict| dict.get(b"ByteRange").is_some())
                .cloned()
        })
        .unwrap();
    let range = signature
        .get(b"ByteRange")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|n| usize::try_from(n.as_int().unwrap()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(range[0], 0);
    let contents = &signature
        .get(b"Contents")
        .unwrap()
        .as_string()
        .unwrap()
        .bytes;
    // DER length excludes the zero padding from the PDF's /Contents slot.
    let cms = der::Tlv::parse(contents).unwrap().0;
    fs::write(path.join("signature.der"), cms.raw).unwrap();
    fs::write(
        path.join("covered.bin"),
        [&pdf[..range[1]], &pdf[range[2]..range[2] + range[3]]].concat(),
    )
    .unwrap();
    let cms = sign::cms::SignedData::parse(cms.raw).unwrap();
    if let Some(token) = cms.signer.timestamp_token {
        fs::write(path.join("timestamp.der"), token).unwrap();
        fs::write(path.join("signature-value.bin"), cms.signer.signature).unwrap();
    }
}

#[test]
#[ignore = "requires an OpenSSL CLI; set T127_OPENSSL to its absolute path"]
fn independent_cms_tsa_and_crl_verification() {
    let fixture = Fixtures::new();
    fixture.validate();
    let tool = std::env::var_os("T127_OPENSSL").expect("T127_OPENSSL");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, cert) in [
        ("ca.pem", &fixture.root.certificate),
        ("signer.pem", &fixture.signer.certificate),
        ("expired.pem", &fixture.expired_signer.certificate),
    ] {
        fs::write(root.join(name), x509::to_pem(cert)).unwrap();
    }
    fs::write(root.join("crl.der"), &fixture.revoked_crl).unwrap();
    let run = |case, args: &[&str], expected: &str, success| {
        let output = Command::new(&tool)
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        let message = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        println!("{case}: {}", message.trim());
        assert_eq!(output.status.success(), success, "{message}");
        assert!(message.contains(expected), "{message}");
    };
    let cms = [
        "cms",
        "-verify",
        "-binary",
        "-inform",
        "DER",
        "-in",
        "signature.der",
        "-content",
        "covered.bin",
        "-CAfile",
        "ca.pem",
        "-no-CApath",
        "-no-CAstore",
        "-purpose",
        "any",
        "-out",
        "verified.bin",
    ];
    write_cms_inputs(root, &fixture.signed);
    run("signed CMS", &cms, "CMS Verification successful", true);
    run(
        "RFC 3161 token",
        &[
            "ts",
            "-verify",
            "-token_in",
            "-in",
            "timestamp.der",
            "-data",
            "signature-value.bin",
            "-CAfile",
            "ca.pem",
            "-CApath",
            ".",
        ],
        "Verification: OK",
        true,
    );
    let covered = fs::read(root.join("covered.bin")).unwrap();
    write_cms_inputs(root, &fixture.changed);
    assert_eq!(fs::read(root.join("covered.bin")).unwrap(), covered);
    run(
        "CMS after incremental page modification",
        &cms,
        "CMS Verification successful",
        true,
    );
    write_cms_inputs(root, &fixture.tampered);
    run("tampered CMS", &cms, "content verify error", false);
    let verify = ["verify", "-CAfile", "ca.pem", "-no-CApath", "-no-CAstore"];
    run(
        "expired certificate",
        &[&verify[..], &["expired.pem"]].concat(),
        "certificate has expired",
        false,
    );
    run(
        "no offline revocation evidence",
        &[&verify[..], &["-crl_check", "signer.pem"]].concat(),
        "unable to get certificate CRL",
        false,
    );
    run(
        "read fixture CRL",
        &["crl", "-inform", "DER", "-in", "crl.der", "-out", "crl.pem"],
        "",
        true,
    );
    run(
        "revoked certificate",
        &[
            &verify[..],
            &["-crl_check", "-CRLfile", "crl.pem", "signer.pem"],
        ]
        .concat(),
        "certificate revoked",
        false,
    );
}

#[gpui_kit::test]
fn unavailable_signing_store_and_cancelled_copy_leave_source_and_history_intact(
    cx: &mut TestAppContext,
) {
    use gpui_kit::prelude::*;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Source.pdf");
    let bytes = blank();
    fs::write(&source, bytes.as_slice()).unwrap();
    let entity = crate::workspace::tests::open(cx);
    let window = cx.windows()[0];
    let (id, working, undo, redo) = cx
        .update_window(window, |_, window, cx| {
            entity.update(cx, |workspace, cx| {
                workspace.session = Session::new().with_clock(|| 1_700_000_000);
                workspace.open_path(source.clone(), cx);
                let id = workspace.active.unwrap();
                for degrees in [90, 90] {
                    assert!(workspace.apply_edit(
                        id,
                        Edit::RotatePages {
                            pages: vec![0],
                            degrees
                        },
                        0,
                        cx
                    ));
                }
                workspace.undo_redo(false, cx);
                let doc = workspace.session.get(id).unwrap();
                let state = (
                    id,
                    workspace.session.save_bytes(id).unwrap(),
                    doc.undo_label().cloned(),
                    doc.redo_label().cloned(),
                );
                workspace.load_signing_identities(
                    || Err(SignError::Crypto("test store unavailable".into())),
                    window,
                    cx,
                );
                state
            })
        })
        .unwrap();
    let assert_source = |workspace: &super::super::Workspace| {
        assert_eq!(workspace.active, Some(id));
        assert_eq!(workspace.documents.iter().count(), 1);
        assert_eq!(fs::read(&source).unwrap(), bytes.as_slice());
        assert_eq!(workspace.session.save_bytes(id).unwrap(), working);
        let doc = workspace.session.get(id).unwrap();
        assert_eq!(doc.undo_label(), undo.as_ref());
        assert_eq!(doc.redo_label(), redo.as_ref());
    };
    cx.run_until_parked();
    cx.update(|cx| {
        let workspace = entity.read(cx);
        assert_source(workspace);
        let diagnostic = workspace.status_diagnostic().unwrap();
        assert_eq!(diagnostic.key, "pdf-signing-store-unavailable");
        assert_eq!(diagnostic.detail(), "test store unavailable");
        assert!(!diagnostic.summary().contains(diagnostic.detail()));
    });

    cx.update_window(cx.windows()[0], |_, window, cx| {
        entity.update(cx, |workspace, cx| {
            workspace.signing.identities = vec![Some(identity("Temporary signer"))];
            workspace.signing.selected = Some(0);
            workspace.signing.place = super::super::Place::Invisible;
            workspace.sign_copy(window, cx);
            assert!(workspace.signing.signing);
        });
    })
    .unwrap();
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    cx.update(|cx| {
        let workspace = entity.read(cx);
        assert_source(workspace);
        assert!(!workspace.signing.signing);
        assert!(workspace.signing.identities[0].is_some());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    });
}
