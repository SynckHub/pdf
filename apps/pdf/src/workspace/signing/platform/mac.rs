use core_foundation::{base::TCFType, date::CFDate};
use security_framework::{
    certificate::SecCertificate,
    policy::{RevocationPolicy, SecPolicy},
    trust::SecTrust,
};

use super::{Certificate, Chain, Time, Trust, seconds};

pub(super) fn chain(
    leaf: &Certificate,
    intermediates: &[Certificate],
    at: Option<Time>,
    online: bool,
    roots: Option<&[Certificate]>,
) -> Option<Chain> {
    let certificates = std::iter::once(leaf)
        .chain(intermediates.iter().filter(|cert| cert.raw != leaf.raw))
        .map(|cert| SecCertificate::from_der(&cert.raw))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let mut flags = RevocationPolicy::USE_ANY_METHOD_AVAILABLE;
    flags.set(RevocationPolicy::NETWORK_ACCESS_DISABLED, !online);
    // Missing evidence leaves the ordinary chain verdict intact. The optional
    // second evaluation requires a positive revocation response.
    let policy = SecPolicy::create_revocation(flags).ok()?;
    let mut trust =
        SecTrust::create_with_certificates(&certificates, &[SecPolicy::create_x509(), policy])
            .ok()?;
    trust.set_network_fetch_allowed(online).ok()?;
    if let Some(roots) = roots {
        let anchors = roots
            .iter()
            .map(|cert| SecCertificate::from_der(&cert.raw))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        trust.set_anchor_certificates(&anchors).ok()?;
        trust.set_trust_anchor_certificates_only(true).ok()?;
    }
    if let Some(at) = at {
        const UNIX_TO_CF_EPOCH: i64 = 978_307_200;
        let date = CFDate::new((seconds(at)? - UNIX_TO_CF_EPOCH) as f64);
        trust.set_trust_verify_date(&date).ok()?;
    }
    const CERTIFICATE_REVOKED: isize = -67820; // errSecCertificateRevoked
    let evaluation = trust.evaluate_with_error();
    let mut detail = evaluation.as_ref().err().map(ToString::to_string);
    let mut result = match evaluation {
        Ok(()) => Trust::Trusted,
        Err(error) if error.code() == CERTIFICATE_REVOKED => Trust::Revoked,
        Err(_) => Trust::Untrusted,
    };
    #[allow(deprecated)]
    let certificates = (0..trust.certificate_count())
        .filter_map(|index| trust.certificate_at_index(index))
        .filter_map(|cert| Certificate::parse(&cert.to_der()).ok())
        .filter(|cert| cert.raw != leaf.raw)
        .collect();
    let revocation_known = result == Trust::Trusted && {
        let policy =
            SecPolicy::create_revocation(flags | RevocationPolicy::REQUIRE_POSITIVE_RESPONSE)
                .ok()?;
        // SecTrustSetPolicies takes both policies so the second evaluation still checks X.509.
        let policies =
            core_foundation::array::CFArray::from_CFTypes(&[SecPolicy::create_x509(), policy]);
        let status = unsafe {
            SecTrustSetPolicies(trust.as_concrete_TypeRef().cast(), policies.as_CFTypeRef())
        };
        status == 0
            && match trust.evaluate_with_error() {
                Ok(()) => true,
                Err(error) if error.code() == CERTIFICATE_REVOKED => {
                    result = Trust::Revoked;
                    detail = Some(error.to_string());
                    true
                }
                Err(error) => {
                    detail = Some(error.to_string());
                    false
                }
            }
    };
    Some(Chain {
        trust: result,
        certificates,
        revocation_known,
        detail,
    })
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecTrustSetPolicies(
        trust: *const std::ffi::c_void,
        policies: core_foundation::base::CFTypeRef,
    ) -> i32;
}
