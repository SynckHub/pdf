use std::{mem::size_of, ptr, slice};

use windows::Win32::{Foundation::FILETIME, Security::Cryptography::*};

use super::{Certificate, Chain, Time, Trust, seconds};

struct Store(HCERTSTORE);
impl Drop for Store {
    fn drop(&mut self) {
        let _ = unsafe { CertCloseStore(Some(self.0), 0) };
    }
}

impl Store {
    fn with_certificates<'a>(certificates: impl Iterator<Item = &'a Certificate>) -> Option<Self> {
        unsafe {
            let store = Self(
                CertOpenStore(
                    CERT_STORE_PROV_MEMORY,
                    CERT_QUERY_ENCODING_TYPE(0),
                    None,
                    CERT_OPEN_STORE_FLAGS(0),
                    None,
                )
                .ok()?,
            );
            for cert in certificates {
                CertAddEncodedCertificateToStore(
                    Some(store.0),
                    X509_ASN_ENCODING,
                    &cert.raw,
                    CERT_STORE_ADD_USE_EXISTING,
                    None,
                )
                .ok()?;
            }
            Some(store)
        }
    }
}

struct Engine(HCERTCHAINENGINE);
impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { CertFreeCertificateChainEngine(Some(self.0)) };
    }
}

struct Leaf(*const CERT_CONTEXT);
impl Drop for Leaf {
    fn drop(&mut self) {
        let _ = unsafe { CertFreeCertificateContext(Some(self.0)) };
    }
}

struct Context(*const CERT_CHAIN_CONTEXT);
impl Drop for Context {
    fn drop(&mut self) {
        unsafe { CertFreeCertificateChain(self.0) };
    }
}

pub(super) fn chain(
    leaf: &Certificate,
    intermediates: &[Certificate],
    at: Option<Time>,
    online: bool,
    roots: Option<&[Certificate]>,
) -> Option<Chain> {
    // All CertContext pointers below are owned by their store or chain, and
    // are copied before the corresponding handle is freed.
    unsafe {
        let store =
            Store::with_certificates(intermediates.iter().filter(|cert| cert.raw != leaf.raw))?;
        let roots = match roots {
            Some(roots) => Some(Store::with_certificates(roots.iter())?),
            None => None,
        };
        let engine = match &roots {
            Some(roots) => {
                // Windows rejects restricted stores next to an exclusive root.
                // CertGetCertificateChain receives the intermediates below.
                let config = CERT_CHAIN_ENGINE_CONFIG {
                    cbSize: size_of::<CERT_CHAIN_ENGINE_CONFIG>() as u32,
                    hExclusiveRoot: roots.0,
                    dwFlags: CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL,
                    ..Default::default()
                };
                let mut handle = HCERTCHAINENGINE::default();
                CertCreateCertificateChainEngine(&config, &mut handle).ok()?;
                Some(Engine(handle))
            }
            None => None,
        };
        let leaf = Leaf(CertCreateCertificateContext(X509_ASN_ENCODING, &leaf.raw));
        if leaf.0.is_null() {
            return None;
        }
        let at = match at {
            Some(at) => {
                const UNIX_TO_FILETIME: i64 = 11_644_473_600;
                let ticks = u64::try_from(seconds(at)? + UNIX_TO_FILETIME)
                    .ok()?
                    .checked_mul(10_000_000)?;
                Some(FILETIME {
                    dwLowDateTime: ticks as u32,
                    dwHighDateTime: (ticks >> 32) as u32,
                })
            }
            None => None,
        };
        let mut flags = CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT;
        if !online {
            flags |= CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL
                | CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY
                | CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE;
        } else {
            flags |= CERT_CHAIN_REVOCATION_ACCUMULATIVE_TIMEOUT;
        }
        let parameters = CERT_CHAIN_PARA {
            cbSize: size_of::<CERT_CHAIN_PARA>() as u32,
            dwUrlRetrievalTimeout: 15_000,
            ..Default::default()
        };
        let mut chain = ptr::null_mut();
        CertGetCertificateChain(
            engine.as_ref().map(|engine| engine.0),
            leaf.0,
            at.as_ref().map(ptr::from_ref),
            Some(store.0),
            &parameters,
            flags,
            None,
            &mut chain,
        )
        .ok()?;
        if chain.is_null() {
            return None;
        }
        let chain = Context(chain);
        let status = (*chain.0).TrustStatus.dwErrorStatus;
        let missing_revocation =
            CERT_TRUST_REVOCATION_STATUS_UNKNOWN | CERT_TRUST_IS_OFFLINE_REVOCATION;
        let trust = if status & CERT_TRUST_IS_REVOKED != 0 {
            Trust::Revoked
        } else if status & !missing_revocation == 0 {
            Trust::Trusted
        } else {
            Trust::Untrusted
        };
        let mut certificates = Vec::new();
        if (*chain.0).cChain != 0 {
            let path = &**(*chain.0).rgpChain;
            for index in 1..path.cElement as usize {
                let element = &**path.rgpElement.add(index);
                let cert = &*element.pCertContext;
                let raw = slice::from_raw_parts(cert.pbCertEncoded, cert.cbCertEncoded as usize);
                if let Ok(cert) = Certificate::parse(raw) {
                    certificates.push(cert);
                }
            }
        }
        Some(Chain {
            trust,
            certificates,
            revocation_known: status == 0,
            detail: (status != 0)
                .then(|| format!("CERT_TRUST_STATUS.dwErrorStatus = {status:#010x}")),
        })
    }
}
