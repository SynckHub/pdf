use pdfcraft_engine::sign::{Certificate, DigitalId, SignError, Time};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Trust {
    Trusted,
    Untrusted,
    Revoked,
    Unknown,
}

pub(super) struct Chain {
    pub trust: Trust,
    pub certificates: Vec<Certificate>,
    pub revocation_known: bool,
    pub detail: Option<String>,
}

impl Default for Chain {
    fn default() -> Self {
        Self {
            trust: Trust::Unknown,
            certificates: Vec::new(),
            revocation_known: false,
            detail: None,
        }
    }
}

pub(super) fn identities() -> Result<Vec<DigitalId>, SignError> {
    #[cfg(target_os = "macos")]
    let identities = pdfcraft_engine::sign::keychain::identities(None)?;
    #[cfg(target_os = "windows")]
    let identities = pdfcraft_engine::sign::windows::identities()?;

    Ok(identities
        .into_iter()
        .filter(|id| {
            id.certificate.public_key.store_signing_key().is_some()
                && id.certificate.signing_problem().is_none()
        })
        .collect())
}

pub(super) fn evaluate(
    certificate: &Certificate,
    intermediates: &[Certificate],
    at: Option<Time>,
    online: bool,
) -> Chain {
    #[cfg(not(test))]
    return native::chain(certificate, intermediates, at, online, None).unwrap_or_default();
    #[cfg(test)]
    {
        let _ = (certificate, intermediates, at, online);
        Chain::default()
    }
}

pub(super) fn seconds(time: Time) -> Option<i64> {
    chrono::NaiveDate::from_ymd_opt(i32::try_from(time.year).ok()?, time.month, time.day)?
        .and_hms_opt(time.hour, time.minute, time.second)
        .map(|date| date.and_utc().timestamp())
}

#[cfg(target_os = "macos")]
#[path = "platform/mac.rs"]
mod native;

#[cfg(target_os = "windows")]
#[path = "platform/windows.rs"]
mod native;

#[cfg(test)]
pub(super) fn evaluate_with_test_roots(
    certificate: &Certificate,
    intermediates: &[Certificate],
    at: Option<Time>,
    roots: &[Certificate],
) -> Chain {
    native::chain(certificate, intermediates, at, false, Some(roots)).unwrap_or_default()
}
