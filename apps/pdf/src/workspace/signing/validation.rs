use std::{collections::HashMap, sync::Arc};

use fluent_bundle::FluentArgs;
use pdfcraft_engine::{
    SignatureInfo,
    sign::{self, Certificate, DigestCache, Modification, Status, TrustStore},
};
use zeroize::Zeroizing;

use crate::workspace::diagnostics::Diagnostic;

use super::platform::{self, Chain, Trust};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    Valid,
    Altered,
    Invalid,
    Untrusted,
    Revoked,
    Expired,
    Unknown,
}

impl Verdict {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Valid => "pdf-signature-valid",
            Self::Altered => "pdf-signature-altered",
            Self::Invalid => "pdf-signature-invalid",
            Self::Untrusted => "pdf-signature-untrusted",
            Self::Revoked => "pdf-signature-revoked",
            Self::Expired => "pdf-signature-expired",
            Self::Unknown => "pdf-signature-unknown",
        }
    }

    pub(super) fn severity(self) -> u8 {
        match self {
            Self::Valid => 0,
            Self::Unknown => 1,
            Self::Untrusted => 2,
            Self::Expired => 3,
            Self::Revoked => 4,
            Self::Invalid => 5,
            Self::Altered => 6,
        }
    }
}

pub(super) struct Report {
    pub info: SignatureInfo,
    pub verdict: Verdict,
    pub revocation_known: bool,
    pub trust_detail: Option<String>,
}

impl Report {
    pub(super) fn diagnostic(&self) -> Diagnostic {
        let mut args = FluentArgs::new();
        args.set("revision", self.info.revision);
        if let Some(signer) = &self.info.signer {
            args.set("signer", signer.clone());
        }
        let detail = self
            .info
            .details
            .iter()
            .map(|detail| detail.message.as_str())
            .chain(self.trust_detail.as_deref())
            .collect::<Vec<_>>()
            .join("\n");
        Diagnostic::new(self.verdict.label(), args, detail)
    }
}

pub(super) struct ValidationInput {
    pub bytes: Arc<Vec<u8>>,
    pub password: Option<Zeroizing<String>>,
    pub signatures: Arc<Vec<SignatureInfo>>,
}

impl ValidationInput {
    pub(super) fn new(doc: &pdfcraft_engine::Document) -> Self {
        Self {
            bytes: doc.bytes.clone(),
            password: doc.password.clone().map(Zeroizing::new),
            signatures: doc.signatures.clone(),
        }
    }

    pub(super) fn validate(
        self,
        online: bool,
        evaluate: impl Fn(&Certificate, &[Certificate], Option<sign::Time>, bool) -> Chain,
    ) -> Vec<Report> {
        let doc = pdfcraft_cos::Document::open_with_password(
            self.bytes.clone(),
            self.password.as_deref().map(String::as_str),
        )
        .ok();
        let cache = DigestCache::default();
        let mut trust = TrustStore::default();
        if let Some(doc) = &doc
            && self.signatures.iter().any(|sig| sig.timestamp)
        {
            trust.certs = timestamp_anchors(doc, &evaluate);
        }
        let timed = if trust.certs.is_empty() {
            self.signatures
        } else if let Some(doc) = &doc {
            Arc::new(sign::pdf::list_cached(doc, &self.bytes, &trust, &cache))
        } else {
            self.signatures
        };
        let mut native = HashMap::new();
        let mut chains = Vec::new();
        for signature in timed.iter().filter(|sig| sig.signed) {
            let at = signature.timestamp_time;
            let result = if let Some(cert) = &signature.certificate {
                native
                    .entry((
                        cert.raw.as_slice(),
                        at.map(|time| time.to_string()),
                        signature
                            .chain
                            .iter()
                            .map(|cert| cert.raw.as_slice())
                            .collect::<Vec<_>>(),
                    ))
                    .or_insert_with(|| evaluate(cert, &signature.chain, at, online))
            } else {
                chains.push((Trust::Unknown, false, None));
                continue;
            };
            // Only admit the exact leaf approved by the OS. An OS-approved path
            // does not make every intermediate a trust anchor for other signatures.
            if result.trust == Trust::Trusted
                && !trust.certs.iter().any(|c| c.raw == cert_raw(signature))
                && let Some(cert) = &signature.certificate
            {
                trust.certs.push(cert.clone());
            }
            chains.push((result.trust, result.revocation_known, result.detail.clone()));
        }
        let signatures = match doc {
            Some(doc) if !trust.certs.is_empty() => {
                Arc::new(sign::pdf::list_cached(&doc, &self.bytes, &trust, &cache))
            }
            _ => timed,
        };
        signatures
            .iter()
            .filter(|sig| sig.signed)
            .cloned()
            .zip(chains)
            .map(|(info, (trust, known, trust_detail))| {
                let revoked = info.details.iter().any(|detail| {
                    detail.pattern == "The signer's certificate has been revoked ({})."
                });
                let embedded_good = info.details.iter().any(|detail| {
                    detail.pattern == "The document's embedded revocation information shows that the signer's certificate has not been revoked."
                });
                let altered = matches!(info.modification, Modification::Disallowed(_))
                    || info.details.iter().any(|detail| {
                        matches!(
                            detail.pattern,
                            "The document has been altered or corrupted since the signature was applied."
                                | "The document has been altered or corrupted since the timestamp was applied."
                        )
                    });
                let expired = info.certificate.as_ref().is_some_and(|cert| {
                    let end = platform::seconds(cert.not_after);
                    let at = info.timestamp_time.and_then(platform::seconds).unwrap_or_else(|| {
                        std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default().as_secs() as i64
                    });
                    end.is_some_and(|end| end < at)
                });
                let verdict = if revoked || trust == Trust::Revoked {
                    Verdict::Revoked
                } else if altered {
                    Verdict::Altered
                } else if info.status == Status::Invalid {
                    Verdict::Invalid
                } else if expired {
                    Verdict::Expired
                } else if trust == Trust::Untrusted {
                    Verdict::Untrusted
                } else if info.status == Status::Valid && trust == Trust::Trusted {
                    Verdict::Valid
                } else {
                    Verdict::Unknown
                };
                Report {
                    info,
                    verdict,
                    revocation_known: known || revoked || trust == Trust::Revoked
                        || (embedded_good && trust == Trust::Trusted),
                    trust_detail,
                }
            })
            .collect()
    }
}

fn cert_raw(info: &SignatureInfo) -> &[u8] {
    info.certificate.as_ref().map_or(&[], |cert| &cert.raw)
}

/// PdfCraft checks the token's imprint and whether its certificate may
/// timestamp. Its trust store needs the TSA leaves that the OS approves.
fn timestamp_anchors(
    doc: &pdfcraft_cos::Document,
    evaluate: &impl Fn(&Certificate, &[Certificate], Option<sign::Time>, bool) -> Chain,
) -> Vec<Certificate> {
    let mut anchors = Vec::<Certificate>::new();
    for (_, object) in doc.scan_objects() {
        let Some(dict) = object
            .as_dict()
            .filter(|dict| dict.get(b"ByteRange").is_some())
        else {
            continue;
        };
        let Some(contents) = dict.get(b"Contents").map(|obj| doc.resolve(obj)) else {
            continue;
        };
        let Some(contents) = contents.as_string() else {
            continue;
        };
        let raw = if dict.name(b"SubFilter") == Some(b"ETSI.RFC3161") {
            contents.bytes.clone()
        } else {
            let Ok(cms) = sign::cms::SignedData::parse(&contents.bytes) else {
                continue;
            };
            let Some(token) = cms.signer.timestamp_token else {
                continue;
            };
            token
        };
        let Ok(token) = sign::timestamp::parse_token(&raw) else {
            continue;
        };
        let Some(cert) = token
            .signer_certificate()
            .filter(Certificate::may_timestamp)
        else {
            continue;
        };
        if !anchors.iter().any(|anchor| anchor.raw == cert.raw)
            && evaluate(
                &cert,
                &sign::timestamp::token_certs(&raw),
                Some(token.gen_time),
                false,
            )
            .trust
                == Trust::Trusted
        {
            anchors.push(cert);
        }
    }
    anchors
}
