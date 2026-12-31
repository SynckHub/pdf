use std::io;

use pdfcraft_cos::{Document, SaveOptions, write_full};
use pdfcraft_engine::{guard, optimizer::OptimizeJob, pdfa};
use zeroize::Zeroizing;

use super::*;

pub(super) enum Export {
    Reduce,
    PdfA,
}

impl Export {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Reduce => key("pdf-reduce-file-size"),
            Self::PdfA => key("pdf-save-pdfa"),
        }
    }

    pub(super) fn file_name(&self) -> &'static str {
        match self {
            Self::Reduce => key("pdf-reduced-output-name"),
            Self::PdfA => key("pdf-pdfa-output-name"),
        }
    }
}

pub(in crate::workspace) struct PreparedCopy {
    pub bytes: Option<Arc<Vec<u8>>>,
    pub detail: SharedString,
    pub issues: Vec<pdfa::Issue>,
    pub filing_issues: Vec<FilingIssue>,
}

impl PreparedCopy {
    pub(in crate::workspace) fn can_save(&self, filing: bool) -> bool {
        self.bytes.is_some() && (!filing || self.filing_issues.is_empty())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::workspace) enum FilingIssue {
    Size,
    Version,
    Page(usize),
}

impl FilingIssue {
    pub(super) fn summary(&self) -> SharedString {
        match self {
            Self::Size => tr("pdf-filing-size"),
            Self::Version => tr("pdf-filing-version"),
            Self::Page(page) => {
                let mut args = FluentArgs::new();
                args.set("page", page + 1);
                tr_args("pdf-filing-page", &args)
            }
        }
    }
}

// CM/ECF accepts PDF/A and rejects JavaScript. The archival check above the
// filing gate checks embedded fonts and forbidden actions in the actual copy.
// https://www.cacb.uscourts.gov/manual/pdf-documents-and-cmecf-rev-712022
// The Central Guide, CM/ECF Procedures, 1.5(e)-(f): 50 MB and US Letter.
// https://www.cacb.uscourts.gov/sites/cacb/files/documents/the-central-guide/TCGSupp5005-4_CMECF-Procedures.pdf
fn filing_issues(document: &Document, length: usize) -> Vec<FilingIssue> {
    let mut issues = Vec::new();
    if length > 50_000_000 {
        issues.push(FilingIssue::Size);
    }
    let version = |version: &[u8]| matches!(version, [b'1', b'.', b'0'..=b'7']);
    let catalog = document.root().map(|root| document.get(root));
    let override_version = catalog
        .as_ref()
        .and_then(|object| object.as_dict())
        .and_then(|dict| dict.get(b"Version"));
    if !document.bytes().get(5..8).is_some_and(version)
        || override_version.is_some_and(|value| {
            document
                .resolve(value)
                .as_name()
                .is_none_or(|name| !version(name))
        })
    {
        issues.push(FilingIssue::Version);
    }
    for (index, page) in pdfcraft_model::pages(document).iter().enumerate() {
        let media = page
            .dict
            .get(b"MediaBox")
            .map(|value| document.resolve(value));
        let size = media.as_ref().and_then(|value| {
            let [x0, y0, x1, y1] = value.as_array()?.as_slice() else {
                return None;
            };
            let coord = |value| document.resolve(value).as_f64().filter(|n| n.is_finite());
            let unit = page.user_unit(document);
            let mut size = [
                (coord(x1)? - coord(x0)?).abs() * unit,
                (coord(y1)? - coord(y0)?).abs() * unit,
            ];
            size.sort_by(f64::total_cmp);
            Some(size)
        });
        if size.is_none_or(|[short, long]| !(0. < short && short <= 612. && long <= 792.)) {
            issues.push(FilingIssue::Page(index));
        }
    }
    issues
}

pub(super) fn reduce(
    job: OptimizeJob,
    before: usize,
    password: Option<Zeroizing<String>>,
    pages: usize,
) -> gpui_kit::Result<PreparedCopy> {
    let (bytes, _) = job.run(|_| true)?;
    let after = bytes.len();
    let mut args = FluentArgs::new();
    args.set("before", before);
    args.set("after", after);
    let summary = tr_args("pdf-reduced-sizes", &args);
    let bytes = if after < before {
        pdfcraft_render::check_pages(
            bytes.clone(),
            password.as_deref().map(String::as_str),
            pages,
        )?;
        Some(bytes)
    } else {
        None
    };
    Ok(PreparedCopy {
        bytes,
        detail: summary,
        issues: Vec::new(),
        filing_issues: Vec::new(),
    })
}

pub(in crate::workspace) fn archival(
    snapshot: Arc<Vec<u8>>,
    password: Option<Zeroizing<String>>,
    pages: usize,
) -> gpui_kit::Result<PreparedCopy> {
    guard(|| {
        let level = pdfa::Level::A2b;
        let mut document =
            Document::open_with_password(snapshot, password.as_deref().map(String::as_str))?;
        pdfa::convert(&mut document, level)?;
        let bytes = Arc::new(write_full(&document, &SaveOptions::default())?);
        let reopened = Document::open(bytes.clone())?;
        let issues = pdfa::verify(&reopened, level);
        let filing_issues = filing_issues(&reopened, bytes.len());
        let (bytes, detail) = if issues.is_empty() {
            pdfcraft_render::check_pages(bytes.clone(), None, pages)?;
            (Some(bytes), tr("pdf-pdfa-checks-passed"))
        } else {
            (None, tr("pdf-pdfa-checks-failed"))
        };
        Ok(PreparedCopy {
            bytes,
            detail,
            issues,
            filing_issues,
        })
    })
    .map_err(io::Error::other)?
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pdfcraft_cos::{Dict, Document, Object, PdfString, SaveOptions, write_full};
    use pdfcraft_engine::pdfa;

    use super::{FilingIssue, archival, filing_issues};

    #[test]
    fn filing_size_boundary_and_version_override() {
        let bytes = pdfcraft_engine::Session::new()
            .create_blank(612., 792., 1)
            .unwrap();
        let mut document = Document::open(bytes).unwrap();
        assert!(filing_issues(&document, 50_000_000).is_empty());
        assert_eq!(filing_issues(&document, 50_000_001), [FilingIssue::Size]);
        document
            .update_dict(document.root().unwrap(), |catalog| {
                catalog.set(b"Version".to_vec(), Object::name("2.0"));
            })
            .unwrap();
        assert_eq!(filing_issues(&document, 1000), [FilingIssue::Version]);
    }

    #[test]
    fn archival_checks_the_serialized_copy_after_stripping_javascript() {
        let bytes = pdfcraft_engine::Session::new()
            .create_blank(612., 792., 1)
            .unwrap();
        let mut document = Document::open(bytes).unwrap();
        document
            .update_dict(document.root().unwrap(), |catalog| {
                let mut script = Dict::new();
                script.set(b"S".to_vec(), Object::name("JavaScript"));
                script.set(
                    b"JS".to_vec(),
                    Object::String(PdfString::literal(b"void 0")),
                );

                catalog.set(b"OpenAction".to_vec(), Object::Dict(script));
            })
            .unwrap();
        assert!(
            pdfa::verify(&document, pdfa::Level::A2b)
                .iter()
                .any(|issue| {
                    issue.clause == "6.5.1" && issue.value.as_deref() == Some("JavaScript")
                })
        );
        let bytes = Arc::new(write_full(&document, &SaveOptions::default()).unwrap());
        let copy = archival(bytes, None, 1).unwrap();
        assert!(copy.can_save(true));
        let copy = Document::open(copy.bytes.unwrap()).unwrap();
        assert!(
            copy.get(copy.root().unwrap())
                .as_dict()
                .unwrap()
                .get(b"OpenAction")
                .is_none()
        );
    }
}
